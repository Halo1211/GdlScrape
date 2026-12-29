//! Crash recovery ported from `ManagementMixin._offer_crash_recovery`.
//!
//! Modal dialogs become a [`RecoveryUi`] callback interface and the database
//! calls go through [`RecoveryStore`], implemented by [`FeatureStore`].

use std::collections::BTreeSet;

use gdl_core::{
    MAX_QUEUE_JOBS, MAX_QUEUE_SOURCE_ROWS, REDACTED, parse_text_database, redact_sensitive_text,
};
use gdl_store::FeatureStore;
use serde_json::Value;

use crate::helpers::interrupted_recovery_commands;
use crate::python_compat::{python_int_value, python_text_or_empty};

/// Dialog title used by every recovery prompt.
pub const RECOVERY_TITLE: &str = "Interrupted download";

/// Recovery database operations (`feature_store.interrupted_runs` and
/// `resolve_interrupted_runs`).
pub trait RecoveryStore {
    fn interrupted_runs(&self) -> Result<Vec<Value>, String>;
    fn resolve_interrupted_runs(&self, ids: &[i64]) -> Result<(), String>;
}

impl RecoveryStore for FeatureStore {
    fn interrupted_runs(&self) -> Result<Vec<Value>, String> {
        FeatureStore::interrupted_runs(self).map_err(|error| error.to_string())
    }

    fn resolve_interrupted_runs(&self, ids: &[i64]) -> Result<(), String> {
        FeatureStore::resolve_interrupted_runs(self, ids).map_err(|error| error.to_string())
    }
}

/// Window callbacks used by the recovery prompt.
pub trait RecoveryUi {
    /// `QMessageBox.question`; `Ok(true)` means `QMessageBox.Yes`.
    fn question(&mut self, title: &str, text: &str) -> Result<bool, String>;
    fn information(&mut self, title: &str, text: &str);
    fn warning(&mut self, title: &str, text: &str);
    fn set_queue_text(&mut self, text: &str) -> Result<(), String>;
    /// Returns true once the resumed download has a durable run record.
    fn start_download(&mut self) -> bool;
    fn start_recovery(&mut self, _run_ids: &[i64]) -> RecoveryStart {
        if self.start_download() {
            RecoveryStart::Started
        } else {
            RecoveryStart::Failed
        }
    }
}

pub enum RecoveryStart {
    Started,
    Pending,
    Failed,
}

fn resolve_runs(
    store: &dyn RecoveryStore,
    run_ids: &BTreeSet<i64>,
    ui: &mut dyn RecoveryUi,
) -> bool {
    let ids: Vec<i64> = run_ids.iter().copied().collect();
    match store.resolve_interrupted_runs(&ids) {
        Ok(()) => true,
        Err(error) => {
            ui.warning(RECOVERY_TITLE, &redact_sensitive_text(&error));
            false
        }
    }
}

/// Offer to reload unfinished runs from a previous session.
///
/// Resolving runs only happens after the user's decision: an error raised by
/// the dialog propagates before `resolve_interrupted_runs` is called.
pub fn offer_crash_recovery(
    store: &dyn RecoveryStore,
    ui: &mut dyn RecoveryUi,
    active_workers: usize,
    management_closed: bool,
) -> Result<(), String> {
    if management_closed || active_workers > 0 {
        return Ok(());
    }
    let mut interrupted = match store.interrupted_runs() {
        Ok(rows) => rows,
        Err(error) => {
            ui.warning(RECOVERY_TITLE, &redact_sensitive_text(&error));
            return Ok(());
        }
    };
    let owner_of = |row: &Value| {
        python_int_value(row.get("owner_pid").unwrap_or(&Value::Null))
            .unwrap_or(0)
            .max(0)
    };
    let owners: BTreeSet<i64> = interrupted.iter().map(owner_of).collect();
    let live_owners: BTreeSet<i64> = owners
        .into_iter()
        .filter(|pid| *pid != 0 && gdl_core::process_is_running(u32::try_from(*pid).unwrap_or(0)))
        .collect();
    interrupted.retain(|row| !live_owners.contains(&owner_of(row)));
    if interrupted.is_empty() {
        return Ok(());
    }
    // Recover complete runs within the same limits used by the queue editor.
    // Resolving an oversized merged queue would otherwise lose the records
    // when the normal start path rejects it. Deferred runs remain in SQLite.
    let mut grouped: Vec<(i64, Vec<Value>)> = Vec::new();
    for row in &interrupted {
        let run_id = python_int_value(row.get("run_id").unwrap_or(&Value::Null))
            .ok_or_else(|| "run_id is not an integer".to_owned())?;
        match grouped.iter_mut().find(|(id, _)| *id == run_id) {
            Some((_, rows)) => rows.push(row.clone()),
            None => grouped.push((run_id, vec![row.clone()])),
        }
    }
    let mut selected: Vec<Value> = Vec::new();
    let mut job_count = 0usize;
    let mut source_rows = 0usize;
    let mut validation_error = String::new();
    for (_, rows) in &grouped {
        let lines = interrupted_recovery_commands(rows);
        let jobs = match parse_text_database(&lines.join("\n")) {
            Ok(jobs) => {
                if !lines.is_empty() && jobs.is_empty() {
                    validation_error =
                        "The recovery record contains no runnable commands.".to_owned();
                    continue;
                }
                jobs
            }
            Err(error) => {
                validation_error = error;
                continue;
            }
        };
        // Allow one sticky-tag reset between serialized runs.
        if job_count + jobs.len() > MAX_QUEUE_JOBS
            || source_rows + lines.len() + 1 > MAX_QUEUE_SOURCE_ROWS
        {
            validation_error =
                "Remaining interrupted runs exceed the queue safety limits.".to_owned();
            continue;
        }
        selected.extend(rows.iter().cloned());
        job_count += jobs.len();
        source_rows += lines.len() + 1;
    }
    if selected.is_empty() {
        ui.warning(RECOVERY_TITLE, &redact_sensitive_text(&validation_error));
        return Ok(());
    }
    let commands = interrupted_recovery_commands(&selected);
    if let Err(error) = parse_text_database(&commands.join("\n")) {
        ui.warning(RECOVERY_TITLE, &redact_sensitive_text(&error));
        return Ok(());
    }
    let pending_count = interrupted.len() - selected.len();
    let unfinished_count = selected
        .iter()
        .filter(|row| {
            !python_text_or_empty(row.get("command").unwrap_or(&Value::Null))
                .trim()
                .is_empty()
        })
        .count();
    let mut run_ids: BTreeSet<i64> = BTreeSet::new();
    for row in &selected {
        run_ids.insert(
            python_int_value(row.get("run_id").unwrap_or(&Value::Null))
                .ok_or_else(|| "run_id is not an integer".to_owned())?,
        );
    }
    if commands.is_empty() {
        resolve_runs(store, &run_ids, ui);
        return Ok(());
    }
    let pending_message = if pending_count > 0 {
        format!(
            "{pending_count} additional record(s) will remain available for a later recovery.\n\n"
        )
    } else {
        String::new()
    };
    let answer = ui.question(
        RECOVERY_TITLE,
        &format!(
            "The previous session ended while {unfinished_count} job(s) were unfinished.\n\n\
             {pending_message}Load and resume them now?"
        ),
    )?;
    if answer {
        ui.set_queue_text(&commands.join("\n"))?;
        if commands.iter().any(|command| command.contains(REDACTED)) {
            ui.information(
                RECOVERY_TITLE,
                "Inline credentials were removed from the recovery record. \
                 Review the loaded commands and re-enter authentication before starting. \
                 The interrupted run remains available for recovery.",
            );
        } else {
            let ids: Vec<_> = run_ids.iter().copied().collect();
            match ui.start_recovery(&ids) {
                RecoveryStart::Started => {
                    resolve_runs(store, &run_ids, ui);
                }
                RecoveryStart::Pending => {}
                RecoveryStart::Failed => ui.information(
                    RECOVERY_TITLE,
                    "The download could not resume automatically. The commands are loaded \
                     and the interrupted run remains available for recovery.",
                ),
            }
        }
    } else {
        resolve_runs(store, &run_ids, ui);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct FakeStore {
        rows: Vec<Value>,
        error: Option<String>,
        resolved: RefCell<Vec<i64>>,
    }

    impl RecoveryStore for FakeStore {
        fn interrupted_runs(&self) -> Result<Vec<Value>, String> {
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(self.rows.clone()),
            }
        }
        fn resolve_interrupted_runs(&self, ids: &[i64]) -> Result<(), String> {
            self.resolved.borrow_mut().extend_from_slice(ids);
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeUi {
        question: Option<Result<bool, String>>,
        asked: Vec<(String, String)>,
        warnings: Vec<(String, String)>,
        information: Vec<(String, String)>,
        queue: Vec<String>,
        started: usize,
        reject_start: bool,
    }

    impl RecoveryUi for FakeUi {
        fn question(&mut self, title: &str, text: &str) -> Result<bool, String> {
            self.asked.push((title.to_owned(), text.to_owned()));
            self.question.clone().unwrap_or(Ok(false))
        }
        fn information(&mut self, title: &str, text: &str) {
            self.information.push((title.to_owned(), text.to_owned()));
        }
        fn warning(&mut self, title: &str, text: &str) {
            self.warnings.push((title.to_owned(), text.to_owned()));
        }
        fn set_queue_text(&mut self, text: &str) -> Result<(), String> {
            self.queue.push(text.to_owned());
            Ok(())
        }
        fn start_download(&mut self) -> bool {
            self.started += 1;
            !self.reject_start
        }
    }

    fn recovery_row(run_id: i64, command: &str) -> Value {
        serde_json::json!({
            "run_id": run_id,
            "command": command,
            "job_index": 0,
            "owner_pid": null,
        })
    }

    #[test]
    fn recovery_record_is_not_resolved_before_user_decision() {
        let store = FakeStore {
            rows: vec![recovery_row(7, "https://example.com/a")],
            ..FakeStore::default()
        };
        let mut ui = FakeUi {
            question: Some(Err("dialog failed".to_owned())),
            ..FakeUi::default()
        };
        let result = offer_crash_recovery(&store, &mut ui, 0, false);
        assert_eq!(result, Err("dialog failed".to_owned()));
        assert!(store.resolved.borrow().is_empty());
    }

    #[test]
    fn no_interrupted_runs_means_no_dialog() {
        let store = FakeStore::default();
        let mut ui = FakeUi::default();
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert!(ui.asked.is_empty());
    }

    #[test]
    fn active_workers_or_closed_manager_skip_recovery() {
        let store = FakeStore {
            rows: vec![recovery_row(7, "https://example.com/a")],
            ..FakeStore::default()
        };
        let mut ui = FakeUi::default();
        assert_eq!(offer_crash_recovery(&store, &mut ui, 1, false), Ok(()));
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, true), Ok(()));
        assert!(ui.asked.is_empty());
    }

    #[test]
    fn accepting_loads_the_queue_resolves_and_starts() {
        let store = FakeStore {
            rows: vec![
                recovery_row(7, "https://example.com/a"),
                recovery_row(7, "https://example.com/b"),
            ],
            ..FakeStore::default()
        };
        let mut ui = FakeUi {
            question: Some(Ok(true)),
            ..FakeUi::default()
        };
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert_eq!(ui.asked.len(), 1);
        assert!(ui.asked[0].1.contains("2 job(s) were unfinished"));
        assert_eq!(
            ui.queue,
            ["https://example.com/a\nhttps://example.com/b".to_owned()]
        );
        assert_eq!(*store.resolved.borrow(), [7]);
        assert_eq!(ui.started, 1);
        assert!(ui.information.is_empty());
    }

    #[test]
    fn redacted_recovery_record_warns_instead_of_starting() {
        let store = FakeStore {
            rows: vec![recovery_row(
                7,
                &format!("gallery-dl --password {REDACTED} https://example.com/a"),
            )],
            ..FakeStore::default()
        };
        let mut ui = FakeUi {
            question: Some(Ok(true)),
            ..FakeUi::default()
        };
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert_eq!(ui.started, 0);
        assert!(store.resolved.borrow().is_empty());
        assert_eq!(ui.information.len(), 1);
        assert!(
            ui.information[0]
                .1
                .contains("Inline credentials were removed")
        );
    }

    #[test]
    fn failed_restart_keeps_interrupted_run_available() {
        let store = FakeStore {
            rows: vec![recovery_row(7, "https://example.com/a")],
            ..FakeStore::default()
        };
        let mut ui = FakeUi {
            question: Some(Ok(true)),
            reject_start: true,
            ..FakeUi::default()
        };
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert_eq!(ui.started, 1);
        assert_eq!(ui.queue, ["https://example.com/a"]);
        assert!(store.resolved.borrow().is_empty());
    }

    #[test]
    fn declining_resolves_without_loading() {
        let store = FakeStore {
            rows: vec![recovery_row(7, "https://example.com/a")],
            ..FakeStore::default()
        };
        let mut ui = FakeUi {
            question: Some(Ok(false)),
            ..FakeUi::default()
        };
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert!(ui.queue.is_empty());
        assert_eq!(*store.resolved.borrow(), [7]);
    }

    #[test]
    fn live_owner_rows_are_ignored() {
        let store = FakeStore {
            rows: vec![serde_json::json!({
                "run_id": 7,
                "command": "https://example.com/a",
                "owner_pid": std::process::id(),
            })],
            ..FakeStore::default()
        };
        let mut ui = FakeUi::default();
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert!(ui.asked.is_empty());
    }

    #[test]
    fn empty_commands_resolve_without_a_prompt() {
        let store = FakeStore {
            rows: vec![recovery_row(7, "")],
            ..FakeStore::default()
        };
        let mut ui = FakeUi::default();
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert!(ui.asked.is_empty());
        assert_eq!(*store.resolved.borrow(), [7]);
    }

    #[test]
    fn database_error_is_reported_without_escaping() {
        let store = FakeStore {
            error: Some("disk I/O error".to_owned()),
            ..FakeStore::default()
        };
        let mut ui = FakeUi::default();
        assert_eq!(offer_crash_recovery(&store, &mut ui, 0, false), Ok(()));
        assert_eq!(
            ui.warnings,
            [(RECOVERY_TITLE.to_owned(), "disk I/O error".to_owned())]
        );
    }
}
