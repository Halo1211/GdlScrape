//! Background process workers ported from `gallery_dl_app/workers.py`.
//!
//! Blocking subprocess work always runs on worker threads (never the GUI
//! thread), every command is executed from an argument list without a
//! shell, and every message that can reach logs, status text, results, or
//! exports passes through the `gdl_core` credential redaction first.
//! Temporary files created here (archive/conversion staging) use private
//! sibling names with owner-only permissions; the temporary *credential*
//! config used for a run is created upstream by the queue/management layer
//! (950/600-style restricted file) and handed to the worker as
//! `WorkerContext::config_path` -- the Python worker likewise only passes
//! it through (`--config`) and never creates or deletes it itself, cleanup
//! happens when the run finishes.
//!
//! # Checklist: Python (`workers.py`) -> Rust
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `_secure_temporary_path` | `compress::secure_temporary_path` (re-exported) | mkstemp-shaped name, 0600 on POSIX ✅ |
//! | `_redact_exception_with_argv` | `process::redact_exception_with_argv` (+ `_redact_exception_with_argv` alias) | Python-`repr` token replacement ✅ |
//! | `DownloadWorker.job_policy` | `DownloadWorker::job_policy` / `WorkerInner::job_policy` | sanitized policy, `or "-"` key ✅ |
//! | `DownloadWorker.wait_for_service_slot` | `BoundedSemaphore` + `ServiceSlotGuard` | 0.2s poll slices, cancel-aware ✅ |
//! | `DownloadWorker.apply_service_delay` | `apply_service_delay` | 0.2s slices, cancel/stop aware ✅ |
//! | `DownloadWorker.build_command` | `command_build::build_command` | `--` boundary explicit-args order fixed ✅ |
//! | `DownloadWorker.command_allows_postprocessing` | `command_build::command_allows_postprocessing` | full inspection-flag list ✅ |
//! | `DownloadWorker.terminate_current_process` | `terminate_current_process` | ✅ |
//! | `DownloadWorker._terminate_process` | `process::terminate_process` (+ `_terminate_process` alias) | graceful signal, `STOP_GRACE_SECONDS` (3s) poll, then whole-tree force kill; Windows `taskkill /T /F` by argument list, no shell ✅ |
//! | `DownloadWorker._terminate_current_process_async` | `terminate_current_process_async` | captures child first, named kill thread ✅ |
//! | `DownloadWorker.cancel_job` | `cancel_job` (inherent + trait) | current-job only, never sets stop ✅ |
//! | `DownloadWorker.postprocessing_interrupted` | `postprocessing_interrupted` | ✅ |
//! | `DownloadWorker.maybe_compress` | `compress::WorkerInner::maybe_compress` | WebP (image crate; lossless -- the crate has no q90 lossy encoder, see `convert_png_to_webp`), ZIP (zip crate), 7z cb* mapping, linked-tree rejection, atomic temps ✅ |
//! | `DownloadWorker.run` | `DownloadWorker::run` / trait `start` | pause-once status, service slot/delay, bounded line reading with drain, redaction, classification incl. download-path precedence, progress throttle (25 items / 30s), `[START]/[DONE]/[FAILED]` logs, per-job `JobDone`, terminal classification by intent ✅ |
//! | `DownloadWorker.stop` | `stop` (inherent + trait) | sets shared stop, async terminate ✅ |
//! | `CommandProbeWorker.run/stop/force_stop` | `probe::CommandProbeWorker` | communicate timeout ladder, stdout+stderr preserved, user-stop suppresses callback, redacted timeout errors ✅ |
//! | Qt signals (`log/status/job_started/job_done/finished_all`) | `gdl_queue::QueueWorkerEvent` channel | ✅ |
//! | `QThread` lifecycle | `gdl_queue::QueueWorker` trait on `DownloadWorker` | ✅ |
//!
//! Known representation differences: OS spawn-error text differs from
//! CPython's (`[WinError 2] ...` vs Rust's `io::Error` display); messages
//! still carry the Python-repr argv and are redacted identically. Bounded
//! line reading decodes UTF-8 incrementally (`errors="replace"` semantics)
//! instead of CPython's text-mode buffer, with the same character bound.

pub mod command_build;
pub mod compress;
pub mod download;
pub mod probe;
pub mod process;

pub use command_build::build_command;
pub use compress::secure_temporary_path;
pub use download::{BoundedSemaphore, DownloadWorker, DownloadWorkerFactory, ServiceSlotGuard};
pub use gdl_core::MAX_LOG_LINE_CHARS;
pub use probe::{CommandProbeWorker, ProbeDoneCallback, ProbeOutcome};
pub use process::{
    ChildHolder, LogLineKind, RawLogLine, classify_log_line, normalize_exit_status, redact_error,
    redact_exception_with_argv, spawn_child, terminate_process, truncate_log_line,
};

/// Grace period between the graceful termination signal and the force
/// kill (`STOP_GRACE_SECONDS` in `core.py`).
pub const STOP_GRACE_SECONDS: f64 = 3.0;

use std::io::{BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gdl_core::redact_sensitive_text;

use crate::process::{
    BoundedLineReader, spawn_child as spawn_group_child, terminate_process as terminate_holder,
};

/// Legacy event type from the first Rust draft of this crate. New code
/// should use `gdl_queue::QueueWorkerEvent`; this enum is kept only so the
/// [`run_command`] helper signature remains source-compatible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerEvent {
    Log {
        worker_id: usize,
        text: String,
    },
    Status {
        worker_id: usize,
        state: String,
        text: String,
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

/// Start an argument-list process without a shell, stream bounded and
/// redacted log lines to `callback`, and stop it via `stop`.
///
/// Compatibility helper kept from the first Rust draft: the queue-driven
/// path is [`DownloadWorker`], which additionally parses progress and
/// per-job results. stderr is merged into the same bounded line stream as
/// stdout (separate pipes, one channel), matching the Python worker's
/// `stderr=STDOUT` behaviour in content if not in interleave order.
pub fn run_command(
    argv: &[String],
    worker_id: usize,
    stop: Arc<AtomicBool>,
    callback: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
) -> Result<i32, String> {
    run_command_with_env(argv, worker_id, stop, callback, &[])
}

/// [`run_command`] with explicit child environment entries (tests/embedding).
pub fn run_command_with_env(
    argv: &[String],
    worker_id: usize,
    stop: Arc<AtomicBool>,
    callback: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
    env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<i32, String> {
    if argv.is_empty() {
        return Err("command is empty".into());
    }
    let child = spawn_group_child(argv, env).map_err(|e| e.to_string())?;
    let holder = Arc::new(crate::process::ChildHolder::new(child));
    let (sender, receiver) = std::sync::mpsc::channel::<crate::process::RawLogLine>();
    for pipe in [0_u8, 1_u8] {
        let pipe_reader: Option<Box<dyn Read + Send>> = match pipe {
            0 => holder
                .take_stdout()
                .map(|out| Box::new(out) as Box<dyn Read + Send>),
            _ => holder
                .take_stderr()
                .map(|err| Box::new(err) as Box<dyn Read + Send>),
        };
        if let Some(reader) = pipe_reader {
            let tx = sender.clone();
            std::thread::spawn(move || {
                let mut lines = BoundedLineReader::new(BufReader::new(reader));
                while let Some(line) = lines.next_line() {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
    }
    drop(sender);
    let interrupted = stop.load(std::sync::atomic::Ordering::SeqCst);
    if interrupted {
        terminate_holder(&holder);
    }
    if !interrupted {
        loop {
            match receiver.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(raw) => {
                    if stop.load(std::sync::atomic::Ordering::SeqCst) {
                        terminate_holder(&holder);
                        break;
                    }
                    if raw.text.is_empty() {
                        continue;
                    }
                    let redacted = redact_sensitive_text(&raw.text);
                    let text = truncate_log_line(&redacted, raw.truncated);
                    callback(WorkerEvent::Log { worker_id, text });
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if stop.load(std::sync::atomic::Ordering::SeqCst) {
                        terminate_holder(&holder);
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    drop(receiver);
    // After a stop request the child was already signaled; bound the wait so
    // an unkillable process cannot hang this worker thread forever, and hand
    // it to the background reaper instead of dropping it unreaped.
    let stopped = stop.load(std::sync::atomic::Ordering::SeqCst);
    let status = if stopped {
        match holder.wait_timeout(std::time::Duration::from_secs_f64(
            crate::STOP_GRACE_SECONDS + 2.0,
        )) {
            Some(status) => Some(status),
            None => {
                terminate_holder(&holder);
                match holder.wait_timeout(std::time::Duration::from_secs(2)) {
                    Some(status) => Some(status),
                    None => {
                        crate::process::reap_in_background(Arc::clone(&holder));
                        return Err("worker process did not exit after termination".into());
                    }
                }
            }
        }
    } else {
        holder.wait_blocking()
    };
    Ok(status.map_or(-1, normalize_exit_status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::Ordering;

    /// Command string that runs the fake-gallery-dl helper test in this
    /// binary as a child process. Behaviour is selected by the
    /// `GDL_WORKER_FAKE_MODE` environment variable, set explicitly per
    /// spawned child via `set_process_env` (never ambient state).
    pub(crate) fn fake_child_command() -> String {
        let exe = std::env::current_exe().expect("current exe");
        // The trailing `--` makes libtest treat every later argv token
        // (job URLs, gallery-dl flags, probe secrets) as filter text
        // instead of rejecting it as an unknown test-harness option.
        format!(
            "\"{}\" fake_gallery_dl_helper --nocapture --",
            exe.display()
        )
    }

    /// Child-process entry point (also an ordinary no-op test in-suite):
    /// when `GDL_WORKER_FAKE_MODE` is set, act as a scripted fake
    /// gallery-dl: print canned lines and exit with a scripted code.
    #[test]
    fn fake_gallery_dl_helper() {
        let Ok(mode) = std::env::var("GDL_WORKER_FAKE_MODE") else {
            return;
        };
        let mut out = std::io::stdout();
        let mut err = std::io::stderr();
        let code: i32 = match mode.as_str() {
            "paths" => {
                println!("D:/Media/error/one.jpg");
                println!("./Media/warning/two.jpg");
                println!("# D:/Media/skip.jpg");
                0
            }
            "exit7" => {
                println!("plain failure");
                let _ = out.flush();
                7
            }
            "oversized" => {
                println!("{}", "X".repeat(MAX_LOG_LINE_CHARS * 8));
                0
            }
            "redact" => {
                println!("https://user:pass@example.com/file?access_token=secret-value");
                0
            }
            "quiet" => 0,
            "probe-streams" => {
                println!("startup warning");
                let _ = out.flush();
                eprintln!("fatal dependency error");
                let _ = err.flush();
                2
            }
            "sleep" => {
                println!("sleeping child");
                let _ = out.flush();
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                }
            }
            other => {
                eprintln!("unknown fake mode: {other}");
                99
            }
        };
        let _ = out.flush();
        let _ = err.flush();
        std::process::exit(code);
    }

    #[test]
    fn run_command_streams_bounded_redacted_lines() {
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        let callback: Arc<dyn Fn(WorkerEvent) + Send + Sync> = Arc::new(move |event| {
            if let WorkerEvent::Log { text, .. } = event {
                sink.lock().expect("lines").push(text);
            }
        });
        // Rebuild argv exactly as split_command would from the fake command
        // string, then append the helper filter token as the job argument.
        let mut argv = gdl_core::split_command(&fake_child_command());
        argv.push("fake_gallery_dl_helper".to_owned());
        let rc = run_command_with_env(
            &argv,
            0,
            Arc::new(AtomicBool::new(false)),
            callback,
            &[(
                std::ffi::OsString::from("GDL_WORKER_FAKE_MODE"),
                std::ffi::OsString::from("redact"),
            )],
        )
        .expect("run command");
        assert_eq!(rc, 0);
        let lines = lines.lock().expect("lines");
        let joined = lines.join("\n");
        assert!(!joined.contains("secret-value"), "{joined}");
        assert!(joined.contains("***REDACTED***"), "{joined}");
    }

    #[test]
    fn run_command_rejects_empty_argv() {
        let callback: Arc<dyn Fn(WorkerEvent) + Send + Sync> = Arc::new(|_| {});
        assert_eq!(
            run_command(&[], 0, Arc::new(AtomicBool::new(false)), callback),
            Err("command is empty".into())
        );
        let _ = Ordering::SeqCst;
    }
}
