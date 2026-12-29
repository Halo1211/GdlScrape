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
use std::sync::atomic::{AtomicUsize, Ordering};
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
    /// Controller sentinel queued after observing an exited thread.
    ThreadExited {
        worker_id: usize,
    },
}

const MAX_PENDING_WORKER_LOGS: usize = 512;

#[derive(Default)]
struct LogBacklog {
    pending: AtomicUsize,
    dropped: AtomicUsize,
}

#[derive(Clone)]
pub struct WorkerEventSender {
    events: mpsc::Sender<QueueWorkerEvent>,
    logs: Arc<LogBacklog>,
}

pub struct WorkerEventReceiver {
    events: mpsc::Receiver<QueueWorkerEvent>,
    logs: Arc<LogBacklog>,
}

pub fn worker_event_channel() -> (WorkerEventSender, WorkerEventReceiver) {
    let (sender, receiver) = mpsc::channel();
    let logs = Arc::new(LogBacklog::default());
    (
        WorkerEventSender {
            events: sender,
            logs: Arc::clone(&logs),
        },
        WorkerEventReceiver {
            events: receiver,
            logs,
        },
    )
}

impl WorkerEventSender {
    pub fn send(&self, event: QueueWorkerEvent) -> Result<(), mpsc::SendError<QueueWorkerEvent>> {
        let log = matches!(event, QueueWorkerEvent::Log { .. });
        if log && self.logs.pending.fetch_add(1, Ordering::Relaxed) >= MAX_PENDING_WORKER_LOGS {
            self.logs.pending.fetch_sub(1, Ordering::Relaxed);
            self.logs.dropped.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        let result = self.events.send(event);
        if log && result.is_err() {
            self.logs.pending.fetch_sub(1, Ordering::Relaxed);
        }
        result
    }
}

impl WorkerEventReceiver {
    fn received(&self, event: QueueWorkerEvent) -> QueueWorkerEvent {
        if matches!(event, QueueWorkerEvent::Log { .. }) {
            self.logs.pending.fetch_sub(1, Ordering::Relaxed);
        }
        event
    }

    pub fn try_recv(&self) -> Result<QueueWorkerEvent, mpsc::TryRecvError> {
        self.events.try_recv().map(|event| self.received(event))
    }

    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<QueueWorkerEvent, mpsc::RecvTimeoutError> {
        self.events
            .recv_timeout(timeout)
            .map(|event| self.received(event))
    }

    pub(crate) fn take_dropped_logs(&self) -> usize {
        self.logs.dropped.swap(0, Ordering::Relaxed)
    }
}

/// Everything the controller hands to one worker at construction time,
/// mirroring the positional `DownloadWorker(...)` arguments in
/// `_start_indices`. Process execution always uses argument lists built
/// from these fields; no shell is ever involved.
#[derive(Clone)]
pub struct WorkerContext {
    pub worker_id: usize,
    pub task_queue: Arc<SharedTaskQueue>,
    pub events: WorkerEventSender,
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
        let (sender, _receiver) = worker_event_channel();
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
    fn log_backpressure_keeps_room_for_terminal_events() {
        let (sender, receiver) = worker_event_channel();
        for _ in 0..MAX_PENDING_WORKER_LOGS + 12 {
            sender
                .send(QueueWorkerEvent::Log {
                    worker_id: 0,
                    text: "log".into(),
                })
                .expect("log");
        }
        sender
            .send(QueueWorkerEvent::FinishedAll { worker_id: 0 })
            .expect("terminal");
        assert_eq!(receiver.take_dropped_logs(), 12);
        for _ in 0..MAX_PENDING_WORKER_LOGS {
            assert!(matches!(
                receiver.try_recv(),
                Ok(QueueWorkerEvent::Log { .. })
            ));
        }
        assert_eq!(
            receiver.try_recv(),
            Ok(QueueWorkerEvent::FinishedAll { worker_id: 0 })
        );
        sender
            .send(QueueWorkerEvent::Log {
                worker_id: 0,
                text: "new".into(),
            })
            .expect("new log");
        assert!(matches!(
            receiver.try_recv(),
            Ok(QueueWorkerEvent::Log { .. })
        ));
    }

    #[test]
    fn instant_worker_reports_finished_all() {
        let (sender, receiver) = worker_event_channel();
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
