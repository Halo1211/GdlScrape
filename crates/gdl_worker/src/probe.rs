//! `CommandProbeWorker` ported from `workers.py`: run a short command
//! (version probes, capability checks) off the GUI thread by argument list
//! (never a shell), report redacted stdout+stderr through a done callback,
//! and support graceful `stop` (process-group signal) plus `force_stop`.

use std::ffi::OsString;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gdl_core::{
    command_string_to_argv, insert_gallery_dl_arguments, normalize_process_return_code,
    redact_sensitive_text,
};

use crate::process::{
    ChildHolder, graceful_signal, lock, normalize_exit_status, python_repr_list,
    redact_exception_with_argv, spawn_child, spawn_pipe_collector,
};

/// Done callback: `(output, return_code, error)` like the Python `done`
/// signal `(str, int, str)`.
pub type ProbeDoneCallback = Arc<dyn Fn(String, i32, String) + Send + Sync>;

/// Outcome of one synchronous probe run (also delivered via callback).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeOutcome {
    pub output: String,
    pub return_code: i32,
    pub error: String,
}

struct ProbeInner {
    command: String,
    args: Vec<String>,
    timeout: Duration,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    proc_holder: Mutex<Option<Arc<ChildHolder>>>,
    done: Mutex<Option<ProbeDoneCallback>>,
    process_env: Mutex<Vec<(OsString, OsString)>>,
}

impl ProbeInner {
    fn emit_done(&self, output: String, return_code: i32, error: String) {
        let callback = lock(&self.done).clone();
        if let Some(callback) = callback {
            callback(output, return_code, error);
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Graceful stop signal to the registered child (group signal with a
    /// direct-terminate fallback), exactly like Python `stop()`.
    fn signal_graceful(&self) {
        let holder = lock(&self.proc_holder).clone();
        let Some(holder) = holder else {
            return;
        };
        if !holder.is_running() {
            return;
        }
        if graceful_signal(holder.pid()).is_err() {
            holder.terminate_direct();
        }
    }

    fn stop_inner(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.signal_graceful();
    }

    /// `run()`: synchronous probe execution. Mirrors the Python control
    /// flow, including the timeout cleanup ladder (graceful stop, bounded
    /// communicate, direct kill, bounded communicate) and the rule that a
    /// user-stopped probe reports nothing.
    fn run_probe(&self) -> ProbeOutcome {
        let suppressed = ProbeOutcome {
            output: String::new(),
            return_code: -1,
            error: String::new(),
        };
        if self.is_stopped() {
            return suppressed;
        }
        let mut cmd = command_string_to_argv(Some(&self.command));
        cmd = insert_gallery_dl_arguments(&cmd, &self.args);
        if cmd.is_empty() {
            let message = redact_exception_with_argv("command is empty", &cmd);
            if !self.is_stopped() {
                self.emit_done(String::new(), -1, message.clone());
            }
            return ProbeOutcome {
                output: String::new(),
                return_code: -1,
                error: message,
            };
        }
        let env = lock(&self.process_env).clone();
        let child = match spawn_child(&cmd, &env) {
            Ok(child) => child,
            Err(error) => {
                let exc = format!("{error}: {}", python_repr_list(&cmd));
                let message = redact_exception_with_argv(&exc, &cmd);
                if !self.is_stopped() {
                    self.emit_done(String::new(), -1, message.clone());
                }
                return ProbeOutcome {
                    output: String::new(),
                    return_code: -1,
                    error: message,
                };
            }
        };
        let holder = Arc::new(ChildHolder::new(child));
        *lock(&self.proc_holder) = Some(Arc::clone(&holder));
        if self.is_stopped() {
            self.stop_inner();
        }

        let outcome = self.communicate(&holder, &cmd);
        // Python `finally`: never leave the child or pipes behind.
        if holder.is_running() {
            holder.kill_direct();
            if holder.wait_timeout(Duration::from_secs(2)).is_none() {
                // Never drop an unreaped child: reap it once it exits.
                crate::process::reap_in_background(Arc::clone(&holder));
            }
        }
        {
            let mut slot = lock(&self.proc_holder);
            let same = slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &holder));
            if same {
                *slot = None;
            }
        }
        outcome
    }

    fn communicate(&self, holder: &Arc<ChildHolder>, cmd: &[String]) -> ProbeOutcome {
        let (sender, receiver) = mpsc::channel::<(bool, Vec<u8>)>();
        if let Some(stdout) = holder.take_stdout() {
            spawn_pipe_collector(stdout, true, sender.clone());
        }
        if let Some(stderr) = holder.take_stderr() {
            spawn_pipe_collector(stderr, false, sender.clone());
        }
        drop(sender);

        let mut stdout_buf: Vec<u8> = Vec::new();
        let mut stderr_buf: Vec<u8> = Vec::new();
        let mut finished = 0_usize;
        let started = Instant::now();
        let status = loop {
            if self.is_stopped() {
                return ProbeOutcome {
                    output: String::new(),
                    return_code: -1,
                    error: String::new(),
                };
            }
            if finished == 2
                && let Some(status) = holder.try_wait()
            {
                break Some(status);
            }
            let remaining = self.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break None;
            }
            let poll = remaining.min(Duration::from_millis(50));
            if finished == 2 {
                thread::sleep(poll);
                continue;
            }
            match receiver.recv_timeout(poll) {
                Ok((true, data)) => {
                    stdout_buf = data;
                    finished += 1;
                }
                Ok((false, data)) => {
                    stderr_buf = data;
                    finished += 1;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => finished = 2,
            }
        };
        let Some(status) = status else {
            self.signal_graceful();
            // Bounded cleanup: graceful signal, up to 2s to drain.
            self.drain_until(&receiver, &mut finished, Duration::from_secs(2));
            if finished < 2 {
                holder.kill_direct();
                self.drain_until(&receiver, &mut finished, Duration::from_secs(2));
            }
            if self.is_stopped() {
                return ProbeOutcome {
                    output: String::new(),
                    return_code: -1,
                    error: String::new(),
                };
            }
            let exc = PythonTimeout::render(cmd, self.timeout);
            let message = redact_exception_with_argv(&exc, cmd);
            self.emit_done(String::new(), -1, message.clone());
            return ProbeOutcome {
                output: String::new(),
                return_code: -1,
                error: message,
            };
        };

        let rc = normalize_process_return_code(i64::from(normalize_exit_status(status)), -1);
        let stdout_text = String::from_utf8_lossy(&stdout_buf).into_owned();
        let stderr_text = String::from_utf8_lossy(&stderr_buf).into_owned();
        let streams: Vec<String> = [stdout_text, stderr_text]
            .iter()
            .map(|stream| stream.trim().to_owned())
            .filter(|stream| !stream.is_empty())
            .collect();
        let joined = if streams.is_empty() {
            format!("Return code: {rc}")
        } else {
            streams.join("\n")
        };
        let output = redact_sensitive_text(&joined);
        if self.is_stopped() {
            return ProbeOutcome {
                output: String::new(),
                return_code: -1,
                error: String::new(),
            };
        }
        self.emit_done(output.clone(), rc, String::new());
        ProbeOutcome {
            output,
            return_code: rc,
            error: String::new(),
        }
    }

    fn drain_until(
        &self,
        receiver: &mpsc::Receiver<(bool, Vec<u8>)>,
        finished: &mut usize,
        window: Duration,
    ) {
        let deadline = Instant::now() + window;
        while *finished < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match receiver.recv_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(_) => *finished += 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Renders the Python `subprocess.TimeoutExpired` text for our timeouts:
/// `Command '['gallery-dl', ...]' timed out after N seconds`.
struct PythonTimeout;

impl PythonTimeout {
    fn render(cmd: &[String], timeout: Duration) -> String {
        let secs = timeout.as_secs();
        if timeout.subsec_nanos() == 0 {
            format!(
                "Command '{}' timed out after {secs} seconds",
                python_repr_list(cmd)
            )
        } else {
            format!(
                "Command '{}' timed out after {} seconds",
                python_repr_list(cmd),
                timeout.as_secs_f64()
            )
        }
    }
}

/// Short-command probe worker. Construct with [`CommandProbeWorker::new`]
/// (or the legacy immediate [`CommandProbeWorker::start`]), register a done
/// callback with `on_done`, then either call [`run`](Self::run)
/// synchronously or [`start_thread`](Self::start_thread) to run it on a
/// background thread -- never on a GUI thread.
pub struct CommandProbeWorker {
    inner: Arc<ProbeInner>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl CommandProbeWorker {
    pub fn new(command: String, args: Vec<String>, timeout: Duration) -> Self {
        Self {
            inner: Arc::new(ProbeInner {
                command,
                args,
                timeout,
                stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                proc_holder: Mutex::new(None),
                done: Mutex::new(None),
                process_env: Mutex::new(Vec::new()),
            }),
            handle: Mutex::new(None),
        }
    }

    /// Legacy immediate-start constructor from the first Rust draft:
    /// spawns the probe thread right away and reports to `done`.
    pub fn start(
        command: String,
        args: Vec<String>,
        timeout: u64,
        done: ProbeDoneCallback,
    ) -> Self {
        let worker = Self::new(command, args, Duration::from_secs(timeout));
        worker.on_done_arc(done);
        worker.start_thread();
        worker
    }

    /// Register the done callback (Python `worker.done.connect(...)`).
    pub fn on_done(&self, callback: impl Fn(String, i32, String) + Send + Sync + 'static) {
        *lock(&self.inner.done) = Some(Arc::new(callback));
    }

    pub fn on_done_arc(&self, callback: ProbeDoneCallback) {
        *lock(&self.inner.done) = Some(callback);
    }

    /// Extra environment entries for the spawned probe (tests/embedding).
    pub fn set_process_env(&self, key: impl Into<OsString>, value: impl Into<OsString>) {
        lock(&self.inner.process_env).push((key.into(), value.into()));
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.is_stopped()
    }

    /// `run()`: execute the probe synchronously on the current thread.
    pub fn run(&self) -> ProbeOutcome {
        self.inner.run_probe()
    }

    /// Start the probe on a background thread (QThread.start equivalent).
    pub fn start_thread(&self) {
        let inner = Arc::clone(&self.inner);
        let handle = thread::spawn(move || {
            let _ = inner.run_probe();
        });
        *lock(&self.handle) = Some(handle);
    }

    /// `stop()`: mark stopped and send the graceful process-group signal.
    pub fn stop(&self) {
        self.inner.stop_inner();
    }

    /// `force_stop()`: mark stopped and kill the probe child directly.
    pub fn force_stop(&self) {
        self.inner
            .stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let holder = lock(&self.inner.proc_holder).clone();
        if let Some(holder) = holder
            && holder.is_running()
        {
            holder.kill_direct();
        }
    }

    pub fn join(&mut self) {
        if let Some(handle) = lock(&self.handle).take() {
            let _ = handle.join();
        }
    }

    pub fn is_finished(&self) -> bool {
        lock(&self.handle)
            .as_ref()
            .is_none_or(|handle| handle.is_finished())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fake_child_command;
    use std::sync::atomic::{AtomicBool, Ordering};

    type CollectedResults = Arc<Mutex<Vec<(String, i32, String)>>>;

    fn collector() -> (ProbeDoneCallback, CollectedResults) {
        let results = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&results);
        (
            Arc::new(move |output, rc, error| {
                sink.lock().expect("results").push((output, rc, error));
            }),
            results,
        )
    }

    #[test]
    fn preserves_both_stdout_and_stderr_diagnostics() {
        // Port of test_probe_preserves_both_stdout_and_stderr_diagnostics.
        let (done, results) = collector();
        let worker =
            CommandProbeWorker::new(fake_child_command(), Vec::new(), Duration::from_secs(10));
        worker.on_done_arc(done);
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "probe-streams");
        let outcome = worker.run();
        assert_eq!(outcome.return_code, 2);
        let results = results.lock().expect("results");
        assert_eq!(results.len(), 1);
        assert!(results[0].0.contains("startup warning"), "{results:?}");
        assert!(
            results[0].0.contains("fatal dependency error"),
            "{results:?}"
        );
        assert_eq!(results[0].1, 2);
    }

    #[test]
    fn options_before_boundary_insert_version_argument() {
        // Port of test_probe_options_go_before_gallery_dl_boundary: with a
        // `gallery-dl --` base the probe args must land before `--`. The
        // fake child ignores them, so verify construction instead.
        let base = gdl_core::command_string_to_argv(Some("gallery-dl --"));
        let argv = insert_gallery_dl_arguments(&base, &["--version".to_owned()]);
        let probe_position = argv
            .iter()
            .position(|arg| arg == "--version")
            .expect("version arg");
        let boundary = argv.iter().position(|arg| arg == "--").expect("boundary");
        assert!(probe_position < boundary, "{argv:?}");
    }

    #[test]
    fn timeout_redacts_credentials_from_error() {
        // Port of test_probe_timeout_redacts_credentials_from_error_signal:
        // the TimeoutExpired text renders argv via repr; the secret value
        // must be replaced by its redacted repr, and a 1-char secret must
        // not corrupt 'gallery-dl'.
        // Guard against test-binary recursion: the fake child is this same
        // test binary, so if its harness ever selects this test again the
        // nested run must not spawn another generation.
        if std::env::var_os("GDL_WORKER_FAKE_CHILD").is_some() {
            return;
        }
        for (secret, mode) in [("probe-secret", "sleep"), ("a", "sleep")] {
            let (done, results) = collector();
            let worker = CommandProbeWorker::new(
                fake_child_command(),
                vec!["--password".to_owned(), secret.to_owned()],
                Duration::from_secs(1),
            );
            worker.on_done_arc(done);
            worker.set_process_env("GDL_WORKER_FAKE_MODE", mode);
            worker.set_process_env("GDL_WORKER_FAKE_CHILD", "1");
            let outcome = worker.run();
            assert_eq!(outcome.return_code, -1);
            let results = results.lock().expect("results");
            assert_eq!(results.len(), 1, "{secret}");
            if secret.len() > 1 {
                assert!(!results[0].2.contains(secret), "{secret}: {}", results[0].2);
            }
            assert!(results[0].2.contains("***REDACTED***"), "{}", results[0].2);
            // The short-secret case proves token-boundary replacement: the
            // helper name (full of the letter 'a') survives intact.
            assert!(
                results[0].2.contains("fake_gallery_dl_helper"),
                "{}",
                results[0].2
            );
            assert!(results[0].2.contains("timed out"), "{}", results[0].2);
            assert!(results[0].2.contains("Command '"), "{}", results[0].2);
        }
    }

    #[test]
    fn user_stop_suppresses_done_callback() {
        let (done, results) = collector();
        let worker =
            CommandProbeWorker::new(fake_child_command(), Vec::new(), Duration::from_secs(30));
        worker.on_done_arc(done);
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "sleep");
        let stopper_worker =
            CommandProbeWorker::new(fake_child_command(), Vec::new(), Duration::from_secs(30));
        // Drive stop from a second thread against the SAME worker: clone
        // the stopping behaviour by spawning with a shared handle is not
        // possible through the public handle, so use the synchronous path:
        // mark stopped before run -- run must return without invoking done.
        let _ = stopper_worker;
        worker.stop();
        let outcome = worker.run();
        assert_eq!(outcome.return_code, -1);
        assert!(results.lock().expect("results").is_empty());
    }

    #[test]
    fn force_stop_kills_sleeping_probe() {
        let (done, results) = collector();
        let mut worker =
            CommandProbeWorker::new(fake_child_command(), Vec::new(), Duration::from_secs(60));
        worker.on_done_arc(done);
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "sleep");
        worker.start_thread();
        // Give the child time to spawn, then force-stop it.
        thread::sleep(Duration::from_millis(300));
        worker.force_stop();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(worker.is_finished());
        worker.join();
        // A user-forced probe reports nothing (Python suppresses done when
        // _probe_stopped is set).
        assert!(results.lock().expect("results").is_empty());
    }

    #[test]
    fn stop_finishes_promptly_when_a_helper_keeps_output_open() {
        let (done, results) = collector();
        let mut worker =
            CommandProbeWorker::new(fake_child_command(), Vec::new(), Duration::from_secs(30));
        worker.on_done_arc(done);
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "inherited-pipes");
        worker.start_thread();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(4) {
            if lock(&worker.inner.proc_holder)
                .as_ref()
                .is_some_and(|holder| holder.try_wait().is_some())
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "probe parent did not exit"
        );
        worker.stop();
        let stopped = Instant::now();
        while !worker.is_finished() && stopped.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(worker.is_finished());
        worker.join();
        assert!(results.lock().expect("results").is_empty());
    }

    #[test]
    fn empty_command_reports_error_once() {
        let called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&called);
        let mut worker = CommandProbeWorker::start(
            String::new(),
            Vec::new(),
            5,
            Arc::new(move |output, rc, error| {
                assert!(output.is_empty());
                assert_eq!(rc, -1);
                assert!(error.contains("command is empty"), "{error}");
                flag.store(true, Ordering::SeqCst);
            }),
        );
        worker.join();
        assert!(called.load(Ordering::SeqCst));
    }

    #[test]
    fn missing_executable_reports_redacted_error() {
        let (done, results) = collector();
        let worker = CommandProbeWorker::new(
            "gdl-worker-definitely-missing-binary-xyz".to_owned(),
            vec!["--password".to_owned(), "probe-secret".to_owned()],
            Duration::from_secs(5),
        );
        worker.on_done_arc(done);
        let outcome = worker.run();
        assert_eq!(outcome.return_code, -1);
        let results = results.lock().expect("results");
        assert_eq!(results.len(), 1);
        assert!(!results[0].2.contains("probe-secret"), "{}", results[0].2);
    }
}
