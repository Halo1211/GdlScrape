//! Shared task queue and run flags replacing Python's `queue.Queue` plus
//! `threading.Event` objects (`stop_event`, `pause_event`) and the
//! lock-guarded `_worker_cancel` set.
//!
//! The controller and every worker hold clones of the same
//! [`std::sync::Arc`]; workers block in [`SharedTaskQueue::get_timeout`]
//! (outside any GUI thread) exactly like the Python worker loop, and consult
//! [`RunFlags`] without a shell ever being involved.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gdl_core::DownloadJob;

/// `(job_index, job)` pair put on the task queue, mirroring Python's
/// `task_queue.put((idx, self.jobs[idx]))`.
pub type QueueTask = (usize, DownloadJob);

struct TaskQueueInner {
    pending: VecDeque<QueueTask>,
    claimed: BTreeMap<usize, usize>,
    unfinished: usize,
}

/// Thread-safe FIFO with Python `queue.Queue` task accounting:
/// `put` increments the unfinished count, `task_done` decrements it, and
/// `get`/`get_timeout` do not.
pub struct SharedTaskQueue {
    inner: Mutex<TaskQueueInner>,
    available: Condvar,
}

impl SharedTaskQueue {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(TaskQueueInner {
                pending: VecDeque::new(),
                claimed: BTreeMap::new(),
                unfinished: 0,
            }),
            available: Condvar::new(),
        }
    }

    /// `Queue.put`
    pub fn put(&self, task: QueueTask) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.pending.push_back(task);
            inner.unfinished += 1;
        }
        self.available.notify_one();
    }

    /// `Queue.get_nowait` returning `None` on `queue.Empty`.
    pub fn get_nowait(&self) -> Option<QueueTask> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut inner| inner.pending.pop_front())
    }

    /// Record ownership in the same critical section as taking a job.
    pub fn take_for_worker(&self, worker_id: usize) -> Option<QueueTask> {
        let mut inner = self.inner.lock().ok()?;
        let task = inner.pending.pop_front()?;
        inner.claimed.insert(worker_id, task.0);
        Some(task)
    }

    /// Settle a worker's claim, returning the index for exit recovery.
    pub fn settle_worker(&self, worker_id: usize) -> Option<usize> {
        let mut inner = self.inner.lock().ok()?;
        let index = inner.claimed.remove(&worker_id)?;
        inner.unfinished = inner.unfinished.saturating_sub(1);
        Some(index)
    }

    /// Blocking `Queue.get(timeout=...)`; returns `None` on timeout so the
    /// worker loop can re-check stop/pause flags, like `workers.py`.
    pub fn get_timeout(&self, timeout: Duration) -> Option<QueueTask> {
        let mut inner = self.inner.lock().ok()?;
        let (guard, _timed_out) = self
            .available
            .wait_timeout_while(inner, timeout, |state| state.pending.is_empty())
            .ok()?;
        inner = guard;
        inner.pending.pop_front()
    }

    /// `Queue.task_done` (never below zero; Python raises `ValueError` on
    /// over-consumption, which the controller never triggers because it only
    /// discards after every worker finished).
    pub fn task_done(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.unfinished = inner.unfinished.saturating_sub(1);
        }
    }

    /// `Queue.unfinished_tasks`
    pub fn unfinished_tasks(&self) -> usize {
        self.inner.lock().map_or(0, |inner| inner.unfinished)
    }

    /// Number of items still waiting to be pulled by a worker.
    pub fn len(&self) -> usize {
        self.inner.lock().map_or(0, |inner| inner.pending.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drain every pending item calling `task_done` for each, mirroring
    /// `_discard_pending_queue_items`. Returns how many items were dropped.
    /// Callers must only use this when no consumer can race the drain.
    pub fn discard_pending(&self) -> usize {
        let mut dropped = 0_usize;
        while self.get_nowait().is_some() {
            self.task_done();
            dropped += 1;
        }
        dropped
    }
}

impl Default for SharedTaskQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Flags shared with workers for one run.
#[derive(Clone)]
pub struct RunFlags {
    /// Python `stop_event.is_set()`.
    pub stop: Arc<AtomicBool>,
    /// Python `pause_event.is_set()` (set means paused).
    pub pause: Arc<AtomicBool>,
    /// Python `_worker_cancel` set guarded by `_worker_cancel_lock`.
    pub cancelled: Arc<Mutex<BTreeSet<usize>>>,
}

impl RunFlags {
    pub fn new() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    /// Isolate the next run from any worker still winding down after rollback.
    pub fn reset_for_run(&mut self) {
        *self = Self::new();
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn set_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn paused(&self) -> bool {
        self.pause.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::SeqCst);
    }

    /// Add one index to the worker-facing cancel set (never removed mid-run).
    pub fn cancel_job(&self, index: usize) {
        if let Ok(mut cancelled) = self.cancelled.lock() {
            cancelled.insert(index);
        }
    }

    pub fn is_cancelled(&self, index: usize) -> bool {
        self.cancelled
            .lock()
            .is_ok_and(|cancelled| cancelled.contains(&index))
    }
}

impl Default for RunFlags {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(raw: &str) -> DownloadJob {
        DownloadJob::new(raw, false, raw)
    }

    #[test]
    fn fifo_order_and_unfinished_accounting() {
        let queue = SharedTaskQueue::new();
        queue.put((0, job("https://example.com/a")));
        queue.put((1, job("https://example.com/b")));
        assert_eq!(queue.unfinished_tasks(), 2);
        assert_eq!(queue.len(), 2);
        let first = queue.get_nowait().expect("first");
        assert_eq!(first.0, 0);
        // get() alone does not settle the task (Python semantics).
        assert_eq!(queue.unfinished_tasks(), 2);
        queue.task_done();
        assert_eq!(queue.unfinished_tasks(), 1);
        let second = queue
            .get_timeout(Duration::from_millis(10))
            .expect("second");
        assert_eq!(second.0, 1);
        queue.task_done();
        assert_eq!(queue.unfinished_tasks(), 0);
        assert!(queue.get_nowait().is_none());
        assert!(queue.get_timeout(Duration::from_millis(1)).is_none());
    }

    #[test]
    fn discard_pending_drains_and_settles_tasks() {
        let queue = SharedTaskQueue::new();
        for index in 0..3 {
            queue.put((index, job("https://example.com/a")));
        }
        assert_eq!(queue.discard_pending(), 3);
        assert_eq!(queue.unfinished_tasks(), 0);
        assert!(queue.is_empty());
        assert_eq!(queue.discard_pending(), 0);
    }

    #[test]
    fn task_done_never_underflows() {
        let queue = SharedTaskQueue::new();
        queue.task_done();
        assert_eq!(queue.unfinished_tasks(), 0);
    }

    #[test]
    fn blocking_get_wakes_on_put() {
        let queue = Arc::new(SharedTaskQueue::new());
        let producer = Arc::clone(&queue);
        let handle = std::thread::spawn(move || {
            producer.put((7, job("https://example.com/a")));
        });
        let task = queue
            .get_timeout(Duration::from_secs(5))
            .expect("task arrives");
        assert_eq!(task.0, 7);
        handle.join().expect("producer");
    }

    #[test]
    fn run_flags_reset_replaces_stop_and_clears_state() {
        let mut flags = RunFlags::new();
        let previous = flags.clone();
        flags.set_stop();
        flags.set_paused(true);
        flags.cancel_job(3);
        assert!(flags.stop_requested() && flags.paused() && flags.is_cancelled(3));
        flags.reset_for_run();
        assert!(!flags.stop_requested());
        assert!(!flags.paused());
        assert!(!flags.is_cancelled(3));
        assert!(previous.stop_requested() && previous.paused() && previous.is_cancelled(3));
        flags.cancel_job(4);
        assert!(!previous.is_cancelled(4));
    }
}
