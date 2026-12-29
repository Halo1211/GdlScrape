//! Scheduler dispatch ported from `ManagementMixin._poll_schedules`.
//!
//! The Qt timer and widgets become a [`SchedulerHost`] callback interface;
//! the SQLite operations go through [`ScheduleStore`], implemented by
//! [`FeatureStore`] in production and by recording fakes in tests.

use std::collections::BTreeMap;

use gdl_core::REDACTED;
use gdl_logic::next_schedule_time;
use gdl_store::{FeatureStore, ScheduleClaim, ScheduledRun};
use serde_json::Value;

use crate::python_compat::{now_seconds, python_int_value, python_text, python_text_or_empty};

/// Delay before retrying a schedule whose dispatch failed (5 minutes).
pub const SCHEDULE_RETRY_SECONDS: f64 = 5.0 * 60.0;

pub struct ClaimedSchedule {
    pub run: ScheduledRun,
    pub name: String,
    pub command_text: String,
    pub account_id: Option<i64>,
}

/// Database-side schedule polling. A valid reservation is handed to
/// `begin_scheduled_run` for the atomic run-record and schedule commit.
pub fn claim_next_schedule(
    store: &FeatureStore,
) -> Result<(Option<ClaimedSchedule>, Option<String>), String> {
    let now = now_seconds();
    let Some(schedule) = store
        .next_due_schedule(now)
        .map_err(|error| error.to_string())?
    else {
        return Ok((None, None));
    };
    let schedule_id = python_int_value(&schedule["id"]).ok_or("Schedule id is invalid")?;
    let due_at =
        gdl_store::feature_store::_finite_timestamp(&schedule["next_run_at"], "next_run_at")?;
    let claim = ScheduleClaim {
        claimed_at: now,
        retry_at: now + SCHEDULE_RETRY_SECONDS,
    };
    if !ScheduleStore::claim_due_schedule(store, schedule_id, &schedule, claim)? {
        return Ok((None, None));
    }
    let name = python_text(&schedule["name"]);
    let command_text = python_text_or_empty(&schedule["command_text"])
        .trim()
        .to_owned();
    let next_run_at = next_schedule_time(&schedule, Some(now));
    if command_text.contains(REDACTED) {
        ScheduleStore::finish_schedule_claim(
            store,
            schedule_id,
            claim,
            claim.retry_at,
            None,
            false,
        )?;
        return Ok((
            None,
            Some(format!(
                "disabled schedule with removed credentials: {name}"
            )),
        ));
    }
    if command_text.is_empty() {
        ScheduleStore::finish_schedule_claim(store, schedule_id, claim, next_run_at, None, true)?;
        return Ok((None, Some(format!("skipped empty schedule: {name}"))));
    }
    let profile = &schedule["account_profile_id"];
    let account_id = python_int_value(profile).filter(|id| *id > 0);
    if !profile.is_null() && profile.as_str() != Some("") && account_id.is_none() {
        return Ok((
            None,
            Some(format!(
                "invalid account profile for {name}; retrying in 5 minutes"
            )),
        ));
    }
    Ok((
        Some(ClaimedSchedule {
            run: ScheduledRun {
                schedule_id,
                due_at,
                claim,
                next_run_at,
            },
            name,
            command_text,
            account_id,
        }),
        None,
    ))
}

/// The schedule operations used by the poll loop.
pub trait ScheduleStore {
    fn due_schedules(&self) -> Result<Vec<Value>, String>;
    fn claim_due_schedule(
        &self,
        id: i64,
        snapshot: &Value,
        claim: ScheduleClaim,
    ) -> Result<bool, String>;
    fn finish_schedule_claim(
        &self,
        id: i64,
        claim: ScheduleClaim,
        next_run_at: f64,
        ran_at: Option<f64>,
        enabled: bool,
    ) -> Result<bool, String>;
}

impl ScheduleStore for FeatureStore {
    fn due_schedules(&self) -> Result<Vec<Value>, String> {
        FeatureStore::due_schedules(self, None).map_err(|error| error.to_string())
    }

    fn claim_due_schedule(
        &self,
        id: i64,
        snapshot: &Value,
        claim: ScheduleClaim,
    ) -> Result<bool, String> {
        let due =
            gdl_store::feature_store::_finite_timestamp(&snapshot["next_run_at"], "next_run_at")?;
        let updated =
            gdl_store::feature_store::_finite_timestamp(&snapshot["updated_at"], "updated_at")?;
        FeatureStore::claim_due_schedule(self, id, due, updated, claim)
            .map_err(|error| error.to_string())
    }

    fn finish_schedule_claim(
        &self,
        id: i64,
        claim: ScheduleClaim,
        next_run_at: f64,
        ran_at: Option<f64>,
        enabled: bool,
    ) -> Result<bool, String> {
        FeatureStore::finish_schedule_claim(self, id, claim, next_run_at, ran_at, enabled)
            .map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PendingScheduleAdvance {
    claim: ScheduleClaim,
    next_run_at: f64,
    ran_at: f64,
}

/// Window callbacks and state the poll loop touches.
pub trait SchedulerHost {
    /// Captured queue snapshot type (`_capture_queue_state`), opaque here.
    type QueueState: Clone;

    fn schedule_store(&self) -> &dyn ScheduleStore;
    fn active_workers(&self) -> usize;
    fn delay_timer_active(&self) -> bool;
    fn management_closed(&self) -> bool;
    fn pending_schedule_advances(&mut self) -> &mut BTreeMap<i64, PendingScheduleAdvance>;
    fn scheduled_queue_restore(&mut self) -> &mut Option<String>;
    fn scheduled_queue_state(&mut self) -> &mut Option<Self::QueueState>;
    fn queue_text(&self) -> String;
    fn set_queue_text(&mut self, text: &str) -> Result<(), String>;
    fn flush_pending_text_edits(&mut self) -> Result<bool, String>;
    fn capture_queue_state(&mut self) -> Result<Self::QueueState, String>;
    fn restore_queue_state(&mut self, state: &Self::QueueState) -> Result<bool, String>;
    fn rebuild_from_text(&mut self) -> Result<bool, String>;
    fn clear_jobs(&mut self);
    fn start_download_now(
        &mut self,
        run_source: &str,
        account_profile_id: Option<i64>,
        use_account_override: bool,
    ) -> Result<bool, String>;
    fn append_log(&mut self, message: &str);
}

/// `_restore_queue_after_scheduled_run`: put the editor text and captured
/// snapshot back after a scheduled run.
pub fn restore_queue_after_scheduled_run<H: SchedulerHost>(host: &mut H) -> Result<bool, String> {
    let Some(previous) = host.scheduled_queue_restore().clone() else {
        return Ok(false);
    };
    host.set_queue_text(&previous)?;
    let state = host.scheduled_queue_state().clone();
    let restored = match state {
        Some(state) => host.restore_queue_state(&state)?,
        None => host.rebuild_from_text()?,
    };
    if !restored {
        return Ok(false);
    }
    *host.scheduled_queue_restore() = None;
    *host.scheduled_queue_state() = None;
    host.append_log("[scheduler] restored the previous manual queue");
    Ok(true)
}

/// One due-schedule poll. Timer scheduling stays with the GUI loop.
pub fn poll_schedules<H: SchedulerHost>(host: &mut H) {
    if host.management_closed() {
        return;
    }
    if let Err(error) = poll_schedules_inner(host) {
        // Database failures must not escape a timer callback. Keep an active
        // scheduled run's queue intact until its workers finish.
        if host.active_workers() == 0 && host.scheduled_queue_restore().is_some() {
            match restore_queue_after_scheduled_run(host) {
                Ok(_) => {}
                Err(restore_error) => {
                    host.append_log(&format!(
                        "[scheduler] queue restore failed: {restore_error}"
                    ));
                }
            }
        }
        host.append_log(&format!(
            "[scheduler] dispatch failed; will retry: {}",
            gdl_core::redact_sensitive_text(&error)
        ));
    }
}

fn poll_schedules_inner<H: SchedulerHost>(host: &mut H) -> Result<(), String> {
    // Retry timestamp writes before selecting due jobs. If a run started while
    // SQLite was temporarily locked, its stale due time must not dispatch the
    // same download again after it finishes.
    let pending: Vec<_> = host
        .pending_schedule_advances()
        .iter()
        .map(|(id, value)| (*id, *value))
        .collect();
    for (schedule_id, advance) in pending {
        host.schedule_store().finish_schedule_claim(
            schedule_id,
            advance.claim,
            advance.next_run_at,
            Some(advance.ran_at),
            true,
        )?;
        host.pending_schedule_advances().remove(&schedule_id);
    }
    if host.active_workers() > 0 || host.delay_timer_active() {
        return Ok(());
    }
    if host.scheduled_queue_restore().is_some() && !restore_queue_after_scheduled_run(host)? {
        return Ok(());
    }
    let due = host.schedule_store().due_schedules()?;
    let Some(schedule) = due.first().cloned() else {
        return Ok(());
    };
    let command_text = python_text_or_empty(schedule.get("command_text").unwrap_or(&Value::Null));
    let command_text = command_text.trim().to_owned();
    let schedule_id = python_int_value(schedule.get("id").unwrap_or(&Value::Null))
        .ok_or_else(|| "schedule id is not an integer".to_owned())?;
    let claimed_at = now_seconds();
    let claim = ScheduleClaim {
        claimed_at,
        retry_at: claimed_at + SCHEDULE_RETRY_SECONDS,
    };
    if !host
        .schedule_store()
        .claim_due_schedule(schedule_id, &schedule, claim)?
    {
        return Ok(());
    }
    let schedule_name = python_text(schedule.get("name").unwrap_or(&Value::Null));
    if command_text.contains(REDACTED) {
        host.schedule_store().finish_schedule_claim(
            schedule_id,
            claim,
            claim.retry_at,
            None,
            false,
        )?;
        host.append_log(&format!(
            "[scheduler] disabled schedule with removed credentials: {schedule_name}"
        ));
        return Ok(());
    }
    if command_text.is_empty() {
        host.schedule_store().finish_schedule_claim(
            schedule_id,
            claim,
            next_schedule_time(&schedule, Some(claimed_at)),
            None,
            true,
        )?;
        host.append_log(&format!(
            "[scheduler] skipped empty schedule: {schedule_name}"
        ));
        return Ok(());
    }
    let raw_account_id = schedule
        .get("account_profile_id")
        .cloned()
        .unwrap_or(Value::Null);
    let account_id = {
        let parsed = python_int_value(&raw_account_id).unwrap_or(0).max(0);
        if parsed == 0 { None } else { Some(parsed) }
    };
    let raw_is_empty = raw_account_id.is_null() || raw_account_id.as_str() == Some("");
    if !raw_is_empty && account_id.is_none() {
        host.append_log(&format!(
            "[scheduler] invalid account profile for {schedule_name}; retrying in 5 minutes"
        ));
        return Ok(());
    }
    if !host.flush_pending_text_edits()? {
        host.append_log(
            "[scheduler] manual queue edits could not be parsed; retrying in 5 minutes",
        );
        return Ok(());
    }
    let state = host.capture_queue_state()?;
    *host.scheduled_queue_state() = Some(state);
    let queue_text = host.queue_text();
    *host.scheduled_queue_restore() = Some(queue_text);
    // A schedule owns its saved text, independently of manual enabled
    // flags/results even when both queues happen to have identical text.
    host.clear_jobs();
    host.set_queue_text(&command_text)?;
    host.append_log(&format!("[scheduler] starting: {schedule_name}"));
    let started =
        match host.start_download_now(&format!("schedule:{schedule_id}"), account_id, true) {
            Ok(started) => started,
            Err(error) => {
                let started = host.active_workers() > 0;
                let state = if started {
                    "workers are active"
                } else {
                    "no workers became active"
                };
                host.append_log(&format!(
                    "[scheduler] unexpected start error for {schedule_name} ({state}): {error}"
                ));
                started
            }
        };
    if started {
        let ran_at = now_seconds();
        let next_run_at = next_schedule_time(&schedule, Some(ran_at));
        host.pending_schedule_advances().insert(
            schedule_id,
            PendingScheduleAdvance {
                claim,
                next_run_at,
                ran_at,
            },
        );
        host.schedule_store().finish_schedule_claim(
            schedule_id,
            claim,
            next_run_at,
            Some(ran_at),
            true,
        )?;
        host.pending_schedule_advances().remove(&schedule_id);
    } else {
        restore_queue_after_scheduled_run(host)?;
        host.append_log(&format!(
            "[scheduler] start failed; retrying in 5 minutes: {schedule_name}"
        ));
    }
    Ok(())
}

/// Validated command text saved by the scheduler tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleCommandText {
    pub raw: String,
    pub safe: String,
}

impl ScheduleCommandText {
    /// Whether inline credentials were replaced by the redacted placeholder.
    pub fn credentials_removed(&self) -> bool {
        self.safe != self.raw
    }
}

/// Editor state of the scheduler tab.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduleForm {
    pub name: String,
    pub frequency: String,
    pub interval_minutes: i64,
    pub time_of_day: String,
    pub weekdays: String,
    pub enabled: bool,
    pub account_profile_id: Option<i64>,
    pub command_text: String,
}

impl Default for ScheduleForm {
    fn default() -> Self {
        Self {
            name: "Daily archive check".to_owned(),
            frequency: "interval".to_owned(),
            interval_minutes: 60,
            time_of_day: "02:00".to_owned(),
            weekdays: "0,1,2,3,4,5,6".to_owned(),
            enabled: true,
            account_profile_id: None,
            command_text: String::new(),
        }
    }
}

/// `QTime.fromString(text, "HH:mm")` validity for the scheduler time field.
fn valid_hh_mm(text: &str) -> bool {
    let mut parts = text.split(':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(hour), Some(minute), None) => {
            hour.len() == 2
                && minute.len() == 2
                && hour.parse::<u32>().is_ok_and(|hour| hour <= 23)
                && minute.parse::<u32>().is_ok_and(|minute| minute <= 59)
        }
        _ => false,
    }
}

impl ScheduleForm {
    /// `load_selected`: fill the form from a persisted schedule record.
    pub fn from_record(record: &Value) -> Self {
        let mut form = ScheduleForm {
            name: python_text(record.get("name").unwrap_or(&Value::Null)),
            frequency: python_text(record.get("frequency").unwrap_or(&Value::Null)),
            interval_minutes: python_int_value(
                record.get("interval_minutes").unwrap_or(&Value::Null),
            )
            .unwrap_or(0),
            weekdays: python_text(record.get("weekdays").unwrap_or(&Value::Null)),
            enabled: crate::python_compat::python_truthy(
                record.get("enabled").unwrap_or(&Value::Null),
            ),
            account_profile_id: record.get("account_profile_id").and_then(Value::as_i64),
            command_text: python_text(record.get("command_text").unwrap_or(&Value::Null)),
            ..ScheduleForm::default()
        };
        let time_text = python_text(record.get("time_of_day").unwrap_or(&Value::Null));
        if valid_hh_mm(&time_text) {
            form.time_of_day = time_text;
        }
        form
    }

    /// `clear_form`: only the name, account and command snapshot reset.
    pub fn clear(&mut self, current_queue: &str) {
        self.name = "Daily archive check".to_owned();
        self.account_profile_id = None;
        self.command_text = current_queue.to_owned();
    }

    /// Values handed to `FeatureStore.save_schedule`, including the computed
    /// next run time.
    pub fn to_values(&self, safe_commands: &str) -> Value {
        let mut values = serde_json::json!({
            "name": self.name,
            "command_text": safe_commands,
            "frequency": self.frequency,
            "interval_minutes": self.interval_minutes,
            "time_of_day": self.time_of_day,
            "weekdays": self.weekdays,
            "enabled": self.enabled,
            "account_profile_id": self.account_profile_id,
        });
        values["next_run_at"] = Value::from(next_schedule_time(&values, None));
        values
    }
}

/// Validate a schedule's queue snapshot and produce its persisted text.
///
/// Python raises `ValueError("The schedule queue must contain at least one
/// runnable job.")` for an empty queue and then stores
/// `redact_sensitive_database_text(raw)`.
pub fn prepare_schedule_commands(raw: &str) -> Result<ScheduleCommandText, String> {
    match gdl_core::parse_text_database(raw) {
        Ok(jobs) if !jobs.is_empty() => Ok(ScheduleCommandText {
            raw: raw.to_owned(),
            safe: gdl_core::redact_sensitive_database_text(raw),
        }),
        Ok(_) => Err("The schedule queue must contain at least one runnable job.".to_owned()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct RecordingStore {
        due: RefCell<Vec<Value>>,
        due_error: RefCell<Option<String>>,
        claims: RefCell<Vec<(i64, ScheduleClaim)>>,
        reject_claim: bool,
        advanced: RefCell<Vec<(i64, f64, Option<f64>)>>,
        deferred: RefCell<Vec<(i64, f64)>>,
        enabled: RefCell<Vec<(i64, bool)>>,
    }

    impl ScheduleStore for RecordingStore {
        fn due_schedules(&self) -> Result<Vec<Value>, String> {
            if let Some(error) = self.due_error.borrow().as_ref() {
                return Err(error.clone());
            }
            Ok(self.due.borrow().clone())
        }
        fn claim_due_schedule(
            &self,
            id: i64,
            _snapshot: &Value,
            claim: ScheduleClaim,
        ) -> Result<bool, String> {
            if self.reject_claim {
                return Ok(false);
            }
            self.claims.borrow_mut().push((id, claim));
            Ok(true)
        }
        fn finish_schedule_claim(
            &self,
            id: i64,
            _claim: ScheduleClaim,
            next_run_at: f64,
            ran_at: Option<f64>,
            enabled: bool,
        ) -> Result<bool, String> {
            if !enabled {
                self.enabled.borrow_mut().push((id, false));
            } else if ran_at.is_some() {
                self.advanced.borrow_mut().push((id, next_run_at, ran_at));
            } else {
                self.deferred.borrow_mut().push((id, next_run_at));
            }
            Ok(true)
        }
    }

    struct TestHost {
        store: RecordingStore,
        workers: Vec<usize>,
        worker_calls: RefCell<usize>,
        delay_timer: bool,
        closed: bool,
        pending: BTreeMap<i64, PendingScheduleAdvance>,
        restore_text: Option<String>,
        restore_state: Option<String>,
        queue: String,
        logs: Vec<String>,
        starts: Vec<(String, Option<i64>, bool)>,
        start_result: Result<bool, String>,
        captured: String,
        restored_state: Option<String>,
        restore_succeeds: bool,
        jobs_cleared: bool,
        flush_ok: bool,
    }

    impl Default for TestHost {
        fn default() -> Self {
            Self {
                store: RecordingStore::default(),
                workers: Vec::new(),
                worker_calls: RefCell::new(0),
                delay_timer: false,
                closed: false,
                pending: BTreeMap::new(),
                restore_text: None,
                restore_state: None,
                queue: "manual queue".to_owned(),
                logs: Vec::new(),
                starts: Vec::new(),
                start_result: Ok(true),
                captured: "snapshot".to_owned(),
                restored_state: None,
                restore_succeeds: true,
                jobs_cleared: false,
                flush_ok: true,
            }
        }
    }

    impl SchedulerHost for TestHost {
        type QueueState = String;

        fn schedule_store(&self) -> &dyn ScheduleStore {
            &self.store
        }
        fn active_workers(&self) -> usize {
            if self.workers.is_empty() {
                return 0;
            }
            let mut calls = self.worker_calls.borrow_mut();
            let index = (*calls).min(self.workers.len() - 1);
            *calls += 1;
            self.workers[index]
        }
        fn delay_timer_active(&self) -> bool {
            self.delay_timer
        }
        fn management_closed(&self) -> bool {
            self.closed
        }
        fn pending_schedule_advances(&mut self) -> &mut BTreeMap<i64, PendingScheduleAdvance> {
            &mut self.pending
        }
        fn scheduled_queue_restore(&mut self) -> &mut Option<String> {
            &mut self.restore_text
        }
        fn scheduled_queue_state(&mut self) -> &mut Option<String> {
            &mut self.restore_state
        }
        fn queue_text(&self) -> String {
            self.queue.clone()
        }
        fn set_queue_text(&mut self, text: &str) -> Result<(), String> {
            self.queue = text.to_owned();
            Ok(())
        }
        fn flush_pending_text_edits(&mut self) -> Result<bool, String> {
            Ok(self.flush_ok)
        }
        fn capture_queue_state(&mut self) -> Result<String, String> {
            Ok(self.captured.clone())
        }
        fn restore_queue_state(&mut self, state: &String) -> Result<bool, String> {
            // The editor text was already restored from scheduled_queue_restore;
            // this only rebuilds the model/table from the snapshot.
            self.restored_state = Some(state.clone());
            Ok(self.restore_succeeds)
        }
        fn rebuild_from_text(&mut self) -> Result<bool, String> {
            Ok(true)
        }
        fn clear_jobs(&mut self) {
            self.jobs_cleared = true;
        }
        fn start_download_now(
            &mut self,
            run_source: &str,
            account_profile_id: Option<i64>,
            use_account_override: bool,
        ) -> Result<bool, String> {
            self.starts.push((
                run_source.to_owned(),
                account_profile_id,
                use_account_override,
            ));
            self.start_result.clone()
        }
        fn append_log(&mut self, message: &str) {
            self.logs.push(message.to_owned());
        }
    }

    fn schedule(id: i64, command: &str) -> Value {
        serde_json::json!({
            "id": id,
            "name": format!("Schedule {id}"),
            "command_text": command,
            "frequency": "interval",
            "interval_minutes": 60,
            "account_profile_id": null,
        })
    }

    #[test]
    fn corrupt_account_profile_id_defers_without_running_publicly() {
        let mut host = TestHost::default();
        let mut row = schedule(13, "https://example.com/a");
        row["account_profile_id"] = Value::String("not-an-id".to_owned());
        host.store.due.borrow_mut().push(row);
        poll_schedules(&mut host);
        assert!(host.starts.is_empty());
        assert!(host.store.advanced.borrow().is_empty());
        assert_eq!(host.store.claims.borrow().len(), 1);
        assert_eq!(host.queue, "manual queue");
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("invalid account profile"))
        );
    }

    #[test]
    fn redacted_legacy_schedule_is_disabled_without_touching_queue() {
        let mut host = TestHost::default();
        host.store.due.borrow_mut().push(schedule(
            11,
            &format!("gallery-dl --password {REDACTED} https://example.com/a"),
        ));
        poll_schedules(&mut host);
        assert_eq!(host.store.enabled.borrow().as_slice(), [(11, false)]);
        assert!(host.starts.is_empty());
        assert_eq!(host.queue, "manual queue");
        assert!(host.store.advanced.borrow().is_empty());
        assert!(host.store.deferred.borrow().is_empty());
        assert!(host.logs.iter().any(|log| log.contains("disabled")));
    }

    #[test]
    fn due_schedule_passes_source_and_pinned_account() {
        let mut host = TestHost::default();
        let mut row = schedule(12, "https://example.com/a");
        row["account_profile_id"] = Value::from(7);
        host.store.due.borrow_mut().push(row);
        poll_schedules(&mut host);
        assert_eq!(host.starts, [("schedule:12".to_owned(), Some(7), true)]);
        assert_eq!(host.store.advanced.borrow().len(), 1);
        assert!(host.store.deferred.borrow().is_empty());
        assert!(host.pending.is_empty());
        assert!(host.jobs_cleared);
        assert_eq!(host.queue, "https://example.com/a");
    }

    #[test]
    fn losing_a_schedule_claim_leaves_the_manual_queue_untouched() {
        let mut host = TestHost::default();
        host.store.reject_claim = true;
        host.store
            .due
            .borrow_mut()
            .push(schedule(2, "https://example.com/a"));
        poll_schedules(&mut host);
        assert!(host.starts.is_empty());
        assert!(!host.jobs_cleared);
        assert_eq!(host.queue, "manual queue");
    }

    #[test]
    fn failed_schedule_start_is_deferred_instead_of_skipped() {
        let mut host = TestHost {
            start_result: Ok(false),
            ..TestHost::default()
        };
        host.store
            .due
            .borrow_mut()
            .push(schedule(12, "https://example.com/a"));
        let before = now_seconds();
        poll_schedules(&mut host);
        let after = now_seconds();
        assert!(host.store.advanced.borrow().is_empty());
        let claims = host.store.claims.borrow();
        assert_eq!(claims.len(), 1);
        let (schedule_id, claim) = claims[0];
        assert_eq!(schedule_id, 12);
        assert!(claim.retry_at >= before + SCHEDULE_RETRY_SECONDS);
        assert!(claim.retry_at <= after + SCHEDULE_RETRY_SECONDS);
        assert_eq!(host.queue, "manual queue", "queue restored");
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("retrying in 5 minutes"))
        );
    }

    #[test]
    fn unexpected_schedule_start_error_restores_queue_and_defers() {
        let mut host = TestHost {
            start_result: Err("simulated failure".to_owned()),
            ..TestHost::default()
        };
        host.store
            .due
            .borrow_mut()
            .push(schedule(13, "https://example.com/a"));
        poll_schedules(&mut host);
        assert!(host.store.advanced.borrow().is_empty());
        assert_eq!(host.store.claims.borrow().len(), 1);
        assert_eq!(host.queue, "manual queue");
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("unexpected start error"))
        );
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("retrying in 5 minutes"))
        );
    }

    #[test]
    fn schedule_error_after_workers_activate_is_committed_without_queue_restore() {
        let mut host = TestHost {
            workers: vec![0, 1],
            start_result: Err("late failure".to_owned()),
            ..TestHost::default()
        };
        host.store
            .due
            .borrow_mut()
            .push(schedule(14, "https://example.com/a"));
        poll_schedules(&mut host);
        assert_eq!(host.store.advanced.borrow().len(), 1);
        assert!(host.store.deferred.borrow().is_empty());
        // The scheduled queue is kept until the workers finish.
        assert_eq!(host.queue, "https://example.com/a");
    }

    #[test]
    fn empty_schedule_is_rescheduled_without_recording_a_run() {
        let mut host = TestHost::default();
        host.store.due.borrow_mut().push(schedule(3, "   "));
        poll_schedules(&mut host);
        assert!(host.starts.is_empty());
        assert!(host.store.advanced.borrow().is_empty());
        assert_eq!(host.store.deferred.borrow().len(), 1);
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("skipped empty schedule"))
        );
    }

    #[test]
    fn pending_timestamp_write_is_retried_before_due_selection() {
        let mut host = TestHost::default();
        host.pending.insert(
            5,
            PendingScheduleAdvance {
                claim: ScheduleClaim {
                    claimed_at: 49.0,
                    retry_at: 349.0,
                },
                next_run_at: 100.0,
                ran_at: 50.0,
            },
        );
        poll_schedules(&mut host);
        assert_eq!(
            host.store.advanced.borrow().as_slice(),
            [(5, 100.0, Some(50.0))]
        );
        assert!(host.pending.is_empty());
    }

    #[test]
    fn claimed_schedule_is_finalized_even_when_its_workers_are_still_running() {
        let mut host = TestHost {
            workers: vec![1],
            ..TestHost::default()
        };
        host.pending.insert(
            8,
            PendingScheduleAdvance {
                claim: ScheduleClaim {
                    claimed_at: 49.0,
                    retry_at: 349.0,
                },
                next_run_at: 100.0,
                ran_at: 50.0,
            },
        );
        host.store
            .due
            .borrow_mut()
            .push(schedule(9, "https://example.com/a"));
        poll_schedules(&mut host);
        assert_eq!(
            host.store.advanced.borrow().as_slice(),
            [(8, 100.0, Some(50.0))]
        );
        assert!(host.pending.is_empty());
        assert!(host.starts.is_empty());
    }

    #[test]
    fn unparsable_pending_edits_defer_without_queue_change() {
        let mut host = TestHost {
            flush_ok: false,
            ..TestHost::default()
        };
        host.store
            .due
            .borrow_mut()
            .push(schedule(9, "https://example.com/a"));
        poll_schedules(&mut host);
        assert!(host.starts.is_empty());
        assert_eq!(host.store.claims.borrow().len(), 1);
        assert_eq!(host.queue, "manual queue");
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("manual queue edits could not be parsed"))
        );
    }

    #[test]
    fn delayed_or_closed_or_running_managers_skip_the_poll() {
        for configure in [
            |host: &mut TestHost| host.delay_timer = true,
            |host: &mut TestHost| host.closed = true,
            |host: &mut TestHost| host.workers = vec![1],
        ] {
            let mut host = TestHost::default();
            host.store
                .due
                .borrow_mut()
                .push(schedule(1, "https://example.com/a"));
            configure(&mut host);
            poll_schedules(&mut host);
            assert!(host.starts.is_empty());
            assert!(host.store.advanced.borrow().is_empty());
        }
    }

    #[test]
    fn stored_queue_is_restored_before_selecting_due_jobs() {
        let mut host = TestHost {
            restore_text: Some("manual".to_owned()),
            restore_state: Some("snapshot".to_owned()),
            ..TestHost::default()
        };
        poll_schedules(&mut host);
        assert_eq!(host.queue, "manual");
        assert_eq!(host.restored_state.as_deref(), Some("snapshot"));
        assert!(host.restore_text.is_none());
        assert!(host.restore_state.is_none());
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("restored the previous manual queue"))
        );
    }

    #[test]
    fn failed_queue_restore_stops_the_poll() {
        let mut host = TestHost {
            restore_text: Some("manual".to_owned()),
            restore_state: Some("snapshot".to_owned()),
            restore_succeeds: false,
            ..TestHost::default()
        };
        host.store
            .due
            .borrow_mut()
            .push(schedule(1, "https://example.com/a"));
        poll_schedules(&mut host);
        assert!(host.starts.is_empty());
        assert_eq!(host.queue, "manual");
        assert!(host.restore_text.is_some());
    }

    #[test]
    fn database_error_is_reported_and_queue_restored() {
        let mut host = TestHost {
            restore_text: Some("manual".to_owned()),
            ..TestHost::default()
        };
        *host.store.due_error.borrow_mut() = Some("database locked".to_owned());
        poll_schedules(&mut host);
        assert_eq!(host.queue, "manual");
        assert!(
            host.logs
                .iter()
                .any(|log| log.contains("dispatch failed; will retry: database locked"))
        );
    }

    #[test]
    fn real_feature_store_advances_and_defers_through_the_trait() {
        let dir = std::env::temp_dir().join(format!("gdl-manage-scheduler-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let store = FeatureStore::new(dir.join("library.sqlite3")).expect("store");
        let id = store
            .save_schedule(
                &serde_json::json!({
                    "command_text": "https://example.com/a",
                    "frequency": "interval",
                    "interval_minutes": 60,
                    "next_run_at": now_seconds() - 1.0,
                    "enabled": true,
                }),
                None,
            )
            .expect("schedule");
        assert_eq!(
            ScheduleStore::due_schedules(&store).expect("due")[0]["id"],
            Value::from(id)
        );
        store
            .advance_schedule(id, now_seconds() + 3600.0, None)
            .expect("advance");
        assert!(
            ScheduleStore::due_schedules(&store)
                .expect("due")
                .is_empty()
        );
        store
            .defer_schedule(id, now_seconds() - 1.0)
            .expect("defer");
        assert_eq!(ScheduleStore::due_schedules(&store).expect("due").len(), 1);
        store.set_schedule_enabled(id, false).expect("disable");
        assert!(
            ScheduleStore::due_schedules(&store)
                .expect("due")
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schedule_commands_are_validated_and_redacted() {
        let prepared = prepare_schedule_commands("https://example.com/a").expect("valid");
        assert_eq!(prepared.raw, "https://example.com/a");
        assert_eq!(prepared.safe, "https://example.com/a");
        assert!(!prepared.credentials_removed());
        let prepared =
            prepare_schedule_commands("gallery-dl --password secret https://example.com/a")
                .expect("valid");
        assert!(prepared.credentials_removed());
        assert!(!prepared.safe.contains("secret"));
        assert_eq!(
            prepare_schedule_commands(""),
            Err("The schedule queue must contain at least one runnable job.".to_owned())
        );
    }

    #[test]
    fn schedule_form_loads_records_and_computes_next_run() {
        let record = serde_json::json!({
            "name": "Hourly",
            "frequency": "interval",
            "interval_minutes": 60,
            "time_of_day": "03:30",
            "weekdays": "1,2",
            "enabled": 1,
            "account_profile_id": 7,
            "command_text": "https://example.com/a",
        });
        let form = ScheduleForm::from_record(&record);
        assert_eq!(form.name, "Hourly");
        assert_eq!(form.time_of_day, "03:30");
        assert!(form.enabled);
        assert_eq!(form.account_profile_id, Some(7));
        let values = form.to_values("https://example.com/a");
        let next = values["next_run_at"].as_f64().expect("next run");
        assert!((next - now_seconds() - 3600.0).abs() < 5.0);
        assert_eq!(values["account_profile_id"], 7);
        // An invalid time keeps the default.
        let invalid = ScheduleForm::from_record(&serde_json::json!({"time_of_day": "25:99"}));
        assert_eq!(invalid.time_of_day, "02:00");
        // A string "0" is truthy in Python (`bool("0")`), unlike the number 0.
        assert!(ScheduleForm::from_record(&serde_json::json!({"enabled": "0"})).enabled);
        assert!(!ScheduleForm::from_record(&serde_json::json!({"enabled": 0})).enabled);
    }

    #[test]
    fn clearing_the_schedule_form_keeps_frequency_fields() {
        let mut form = ScheduleForm {
            frequency: "weekly".to_owned(),
            interval_minutes: 5,
            name: "Custom".to_owned(),
            account_profile_id: Some(3),
            command_text: "old".to_owned(),
            ..ScheduleForm::default()
        };
        form.clear("current queue");
        assert_eq!(form.name, "Daily archive check");
        assert_eq!(form.account_profile_id, None);
        assert_eq!(form.command_text, "current queue");
        assert_eq!(form.frequency, "weekly");
        assert_eq!(form.interval_minutes, 5);
    }
}
