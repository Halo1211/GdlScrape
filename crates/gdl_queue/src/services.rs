//! Callbacks replacing the other `MainWindow` mixins and the feature store
//! that `queue_controller.py` reaches through `self`:
//!
//! - `show_compact_message(title, detail, level)` -> [`QueueServices::show_message`]
//! - `QMessageBox.question(...) == QMessageBox.Yes` -> [`QueueServices::confirm`]
//! - `feature_store.begin_run/mark_run_item/finish_run/update_library_result`
//!   -> [`QueueServices::begin_run`] / [`QueueServices::mark_run_item`] /
//!   [`QueueServices::finish_run`] / [`QueueServices::update_library_result`]
//! - `write_history(idx, result)` (advanced_tools, which itself catches and
//!   reports `writing history` failures) -> [`QueueServices::write_history`]
//! - `prepare_active_account_config(...)` / `cleanup_run_account_config()`
//!   (management) -> [`QueueServices::prepare_active_account_config`] /
//!   [`QueueServices::cleanup_run_account_config`]
//! - `run_preflight_audit(indices)` (reports) ->
//!   [`QueueServices::run_preflight_audit`]
//! - `notify_finished()` (advanced_tools) -> [`QueueServices::notify_finished`]
//! - `open_path(path)` (core) -> [`QueueServices::open_path`], defaulting to
//!   the `gdl_core` argument-list opener (never a shell).
//!
//! Every method has a safe default (confirmations answer "no", the audit
//! passes, persistence is a no-op returning run id 0) so the controller is
//! usable headless in tests; the GUI supplies real implementations.

use std::any::Any;
use std::path::Path;
use std::sync::mpsc;

use gdl_core::{DownloadJob, JobResult};

pub struct PreparedRun {
    pub id: i64,
    pub account_config: Option<String>,
}

pub enum RunPreparation {
    Ready(Result<PreparedRun, String>),
    Pending(mpsc::Receiver<Result<PreparedRun, String>>),
}

/// Persistence, dialog and account-config hooks used by the controller.
pub trait QueueServices: Send + Any {
    /// `show_compact_message(title, detail, level)` where level is
    /// `"info"`, `"warning"` or `"error"`. Widget construction: GUI, nanti.
    fn show_message(&mut self, _title: &str, _detail: &str, _level: &str) {}

    /// `QMessageBox.question(...) == QMessageBox.Yes`. Defaults to "no" so
    /// destructive or scheduling actions never proceed without a user.
    fn confirm(&mut self, _title: &str, _prompt: &str) -> bool {
        false
    }

    /// `feature_store.begin_run(jobs, indices, source)`; returns the run id.
    fn begin_run(
        &mut self,
        _jobs: &[DownloadJob],
        _indices: &[usize],
        _source: &str,
    ) -> Result<i64, String> {
        Ok(0)
    }

    fn prepare_run(
        &mut self,
        jobs: &[DownloadJob],
        indices: &[usize],
        source: &str,
        account_profile_id: Option<i64>,
        use_active_default: bool,
    ) -> RunPreparation {
        RunPreparation::Ready((|| {
            let account_config =
                self.prepare_active_account_config(account_profile_id, use_active_default)?;
            let id = self.begin_run(jobs, indices, source)?;
            Ok(PreparedRun { id, account_config })
        })())
    }

    /// `feature_store.mark_run_item(run_id, idx, status, downloaded=..,
    /// skipped=.., return_code=.., message=..)`.
    #[allow(clippy::too_many_arguments)]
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
        Ok(())
    }

    /// `feature_store.finish_run(run_id, status)`.
    fn finish_run(&mut self, _run_id: Option<i64>, _status: &str) -> Result<(), String> {
        Ok(())
    }

    fn fail_run_start(&mut self, run_id: Option<i64>) -> Result<(), String> {
        self.finish_run(run_id, "start_failed")
    }

    /// `feature_store.update_library_result(url, status, downloaded)`.
    fn update_library_result(
        &mut self,
        _url: &str,
        _status: &str,
        _downloaded: usize,
    ) -> Result<(), String> {
        Ok(())
    }

    /// `write_history(idx, result)` from advanced_tools. The controller
    /// guards the index range and reports failures as `"writing history"`,
    /// exactly like the Python helper.
    fn write_history(&mut self, _job: &DownloadJob, _result: &JobResult) -> Result<(), String> {
        Ok(())
    }

    fn write_job_outcome(
        &mut self,
        run_id: Option<i64>,
        job: Option<&DownloadJob>,
        result: &JobResult,
        record_history: bool,
    ) -> Result<(), String> {
        let history = if let Some(job) = job.filter(|_| record_history) {
            self.write_history(job, result)
        } else {
            Ok(())
        };
        self.mark_run_item(
            run_id,
            result.idx,
            &result.status,
            result.downloaded,
            result.skipped,
            result.rc,
            &result.message,
        )?;
        if let Some(job) = job {
            self.update_library_result(&job.url, &result.status, result.downloaded)?;
        }
        history
    }

    /// `prepare_active_account_config(account_profile_id,
    /// use_active_default=...)`; `Ok(None)` keeps the configured path.
    fn prepare_active_account_config(
        &mut self,
        _account_profile_id: Option<i64>,
        _use_active_default: bool,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// `cleanup_run_account_config()`.
    fn cleanup_run_account_config(&mut self) {}

    /// `run_preflight_audit(indices)` from reports; `false` aborts the run.
    fn run_preflight_audit(&mut self, _indices: &[usize]) -> bool {
        true
    }

    /// `notify_finished()` (tray notification; GUI, nanti).
    fn notify_finished(&mut self) {}

    /// Open a folder with the OS handler via an argument list.
    fn open_path(&mut self, path: &Path) -> bool {
        gdl_core::open_path(path)
    }
}

impl dyn QueueServices {
    /// Downcast to a concrete services implementation (used by tests and
    /// by GUI adapters that keep extra state).
    pub fn downcast_ref<T: QueueServices + 'static>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref::<T>()
    }
}

/// Services implementation with every default behavior (headless/no-op).
#[derive(Debug, Default)]
pub struct NoopQueueServices;

impl QueueServices for NoopQueueServices {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe_noops() {
        let mut services = NoopQueueServices;
        assert!(!services.confirm("t", "p"));
        assert!(services.run_preflight_audit(&[0]));
        assert_eq!(services.begin_run(&[], &[0], "manual"), Ok(0));
        assert_eq!(services.prepare_active_account_config(None, true), Ok(None));
        services.show_message("t", "d", "info");
        services.cleanup_run_account_config();
        services.notify_finished();
        // open_path delegates to the OS opener (explorer/xdg-open), which
        // spawns successfully even for missing folders; spawn failure is
        // covered by the gdl_core opener tests.
    }
}
