//! Subprocess primitives ported from the process-lifecycle helpers in
//! `gallery_dl_app/workers.py`.
//!
//! Every process is spawned from an argument list -- no shell is ever
//! involved. Children are started in their own process group (Windows:
//! `CREATE_NEW_PROCESS_GROUP`; POSIX: `process_group(0)`) so termination can
//! signal the whole tree the way the Python worker does, and the graceful
//! signal is always followed by a bounded grace period before the force
//! kill.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gdl_core::{
    MAX_LOG_LINE_CHARS, executable_file_available, normalize_process_return_code,
    redact_sensitive_argv, redact_sensitive_text,
};

/// Lock a mutex, recovering the payload if a previous holder panicked --
/// the mutexes here only guard process state, never invariants that a
/// panic could corrupt.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Python `repr(str)` for one argv value (single quotes unless that would
/// need escaping a single quote while double quotes are free).
pub fn python_repr_string(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python `repr(list[str])` as rendered inside subprocess exception text.
pub fn python_repr_list(argv: &[String]) -> String {
    let parts: Vec<String> = argv.iter().map(|arg| python_repr_string(arg)).collect();
    format!("[{}]", parts.join(", "))
}

/// `_redact_exception_with_argv`: redact argv values embedded in a
/// subprocess exception representation. The redaction matches the exact
/// Python `repr(original)` token (including its quotes), so a short secret
/// such as `a` cannot corrupt unrelated words containing that letter.
pub fn redact_exception_with_argv(message: &str, argv: &[String]) -> String {
    let mut value = redact_sensitive_text(message);
    for (raw, safe) in argv.iter().zip(redact_sensitive_argv(argv)) {
        if !raw.is_empty() && raw != &safe {
            value = value.replace(&python_repr_string(raw), &python_repr_string(&safe));
        }
    }
    redact_sensitive_text(&value)
}

/// Python-name alias kept for checklist/grep parity with `workers.py`.
#[doc(hidden)]
pub fn _redact_exception_with_argv(message: &str, argv: &[String]) -> String {
    redact_exception_with_argv(message, argv)
}

/// Backward-compatible name from the first Rust draft of this crate.
pub fn redact_error(message: &str, argv: &[String]) -> String {
    redact_exception_with_argv(message, argv)
}

/// Normalize an exit status the way `normalize_process_return_code` sees the
/// Python `Popen.returncode`: POSIX signal deaths become `-signal`.
pub fn normalize_exit_status(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return normalize_process_return_code(i64::from(code), -1);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    -1
}

/// A spawned child plus the cached exit status, shareable between the
/// worker thread that reads its output and the asynchronous termination
/// thread. The pid is captured at spawn time, so a delayed termination can
/// never act on a different job's process.
pub struct ChildHolder {
    pid: u32,
    inner: Mutex<Option<Child>>,
    status: Mutex<Option<ExitStatus>>,
    terminate_lock: Mutex<()>,
}

impl ChildHolder {
    pub fn new(child: Child) -> Self {
        let pid = child.id();
        Self {
            pid,
            inner: Mutex::new(Some(child)),
            status: Mutex::new(None),
            terminate_lock: Mutex::new(()),
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// `Popen.poll()`: `Some(status)` once the child has exited (the status
    /// is cached, so repeated polls are free), `None` while it runs.
    pub fn try_wait(&self) -> Option<ExitStatus> {
        if let Some(status) = *lock(&self.status) {
            return Some(status);
        }
        let mut guard = lock(&self.inner);
        let Some(child) = guard.as_mut() else {
            return *lock(&self.status);
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                *lock(&self.status) = Some(status);
                *guard = None;
                Some(status)
            }
            _ => None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.try_wait().is_none() && lock(&self.inner).is_some()
    }

    pub fn wait_timeout(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.try_wait() {
                return Some(status);
            }
            if !self.is_running() || Instant::now() >= deadline {
                return self.try_wait();
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Blocking wait, polling `try_wait` so other threads can still signal
    /// or kill the child while this thread waits.
    pub fn wait_blocking(&self) -> Option<ExitStatus> {
        self.wait_blocking_with(|| {})
    }

    fn wait_blocking_with(&self, mut after_poll: impl FnMut()) -> Option<ExitStatus> {
        loop {
            if let Some(status) = self.try_wait() {
                return Some(status);
            }
            after_poll();
            if !self.is_running() {
                return self.try_wait();
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// `Popen.kill()`: SIGKILL on POSIX, `TerminateProcess` on Windows.
    pub fn kill_direct(&self) {
        if let Some(child) = lock(&self.inner).as_mut() {
            let _ = child.kill();
        }
    }

    /// `Popen.terminate()` fallback used when the process-group signal
    /// itself fails: SIGTERM to the pid on POSIX, TerminateProcess on
    /// Windows (identical to `kill()` there, exactly as in Python).
    pub(crate) fn terminate_direct(&self) {
        #[cfg(unix)]
        {
            // SAFETY: `pid` is the pid of a live child we spawned; `kill`
            // with a plain signal number is always valid.
            let rc = unsafe { libc::kill(i32::try_from(self.pid).unwrap_or(-1), libc::SIGTERM) };
            if rc == 0 {
                return;
            }
        }
        self.kill_direct();
    }

    pub(crate) fn take_stdout(&self) -> Option<ChildStdout> {
        lock(&self.inner)
            .as_mut()
            .and_then(|child| child.stdout.take())
    }

    pub(crate) fn take_stderr(&self) -> Option<ChildStderr> {
        lock(&self.inner)
            .as_mut()
            .and_then(|child| child.stderr.take())
    }
}

/// Spawn `argv` (never through a shell) in a new process group with stdin
/// closed and both output streams piped.
pub fn spawn_child(argv: &[String], env: &[(OsString, OsString)]) -> io::Result<Child> {
    let Some(program) = argv.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command is empty",
        ));
    };
    let mut command = Command::new(program);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    configure_process_group(&mut command);
    command.spawn()
}

/// Put the child in its own process group so group signals reach the whole
/// tree: `CREATE_NEW_PROCESS_GROUP` on Windows, `process_group(0)` on POSIX.
pub(crate) fn configure_process_group(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_PROCESS_GROUP allows delivering CTRL_BREAK_EVENT to
        // the child and its descendants. CREATE_NO_WINDOW keeps gallery-dl
        // and helper tools from opening a console window: the GUI has no
        // console of its own in release builds.
        command.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

/// The graceful first signal: Windows `GenerateConsoleCtrlEvent` with
/// `CTRL_BREAK_EVENT` (reaches the whole group, letting the child clean
/// up), POSIX `killpg(SIGTERM)`.
pub(crate) fn graceful_signal(pid: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
        // SAFETY: `pid` is the process-group id of a child spawned with
        // CREATE_NEW_PROCESS_GROUP; the event constant is a plain integer.
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        let pgid = i32::try_from(pid).unwrap_or(-1);
        // SAFETY: `pid` is the group id of a child spawned with
        // process_group(0); killpg with a plain signal number is valid.
        if unsafe { libc::killpg(pgid, libc::SIGTERM) } == 0 {
            return Ok(());
        }
        return Err(io::Error::last_os_error());
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no process-group signal",
        ))
    }
}

/// Force-kill the whole tree after the grace period: `taskkill /T /F` on
/// Windows (an argument list, never a shell; bounded to ten seconds like
/// Python's `subprocess.run(..., timeout=10)`), `killpg(SIGKILL)` on POSIX.
fn force_kill_tree(pid: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill");
        command
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(_status)) => return Ok(()),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "taskkill timed out",
                        ));
                    }
                }
                Err(error) => return Err(error),
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    #[cfg(unix)]
    {
        let pgid = i32::try_from(pid).unwrap_or(-1);
        // SAFETY: see `graceful_signal`.
        if unsafe { libc::killpg(pgid, libc::SIGKILL) } == 0 {
            return Ok(());
        }
        return Err(io::Error::last_os_error());
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no process-group force kill",
        ))
    }
}

/// Wait for the process even if it closed its pipes early, and keep checking
/// cancellation during that wait.
pub(crate) fn wait_for_child_or_stop(
    holder: &ChildHolder,
    interrupted: impl Fn() -> bool,
) -> Option<ExitStatus> {
    loop {
        if interrupted() {
            terminate_process(holder);
            return holder.wait_timeout(Duration::from_secs(2));
        }
        if let Some(status) = holder.wait_timeout(Duration::from_millis(50)) {
            return Some(status);
        }
    }
}

/// `_terminate_process`: graceful signal, `STOP_GRACE_SECONDS` of polling,
/// then a force kill of the whole process tree with a direct-kill fallback
/// -- exactly the Python sequence. Concurrent terminations of the same
/// child are serialized.
pub fn terminate_process(holder: &ChildHolder) {
    let _serialization = lock(&holder.terminate_lock);
    if !holder.is_running() {
        return;
    }
    if graceful_signal(holder.pid()).is_err() {
        holder.terminate_direct();
    }
    let deadline = Instant::now() + Duration::from_secs_f64(crate::STOP_GRACE_SECONDS);
    while Instant::now() < deadline {
        if !holder.is_running() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    match force_kill_tree(holder.pid()) {
        Ok(()) => {
            if holder.is_running() {
                holder.kill_direct();
            }
        }
        Err(_) => holder.kill_direct(),
    }
}

/// Python-name alias (`_terminate_process`) for grep parity with `workers.py`.
#[doc(hidden)]
pub fn _terminate_process(holder: &ChildHolder) {
    terminate_process(holder);
}

/// One bounded logical output line read from a child pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawLogLine {
    /// First `MAX_LOG_LINE_CHARS + 1` characters of the logical line.
    pub text: String,
    /// True when the logical line exceeded `MAX_LOG_LINE_CHARS` characters
    /// (the remainder of the line has already been drained/discarded).
    pub truncated: bool,
}

/// Reader matching the Python bounded `readline(MAX_LOG_LINE_CHARS + 1)`
/// plus drain loop: an oversized logical line is consumed to its end in
/// bounded fragments, but only the first fragment is reported, so a
/// malformed child can never force an unbounded allocation. Line endings
/// follow Python's universal-newline text mode (`\n`, `\r\n`, `\r`), and
/// undecodable bytes become U+FFFD like `errors="replace"`.
pub struct BoundedLineReader<R: BufRead> {
    inner: R,
    skip_lf: bool,
}

impl<R: BufRead> BoundedLineReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            skip_lf: false,
        }
    }

    fn read_byte(&mut self) -> Option<u8> {
        match self.inner.fill_buf() {
            Ok(buf) if !buf.is_empty() => {
                let byte = buf[0];
                self.inner.consume(1);
                Some(byte)
            }
            _ => None,
        }
    }

    fn peek_byte(&mut self) -> Option<u8> {
        match self.inner.fill_buf() {
            Ok(buf) if !buf.is_empty() => Some(buf[0]),
            _ => None,
        }
    }

    pub fn next_line(&mut self) -> Option<RawLogLine> {
        if self.skip_lf {
            self.skip_lf = false;
            if self.peek_byte() == Some(b'\n') {
                let _ = self.read_byte();
            }
        }
        let mut text = String::new();
        let mut stored = 0_usize;
        let mut saw_any = false;
        let mut saw_terminator = false;
        let mut pending: Vec<u8> = Vec::new();
        while let Some(byte) = self.read_byte() {
            if byte == b'\n' || byte == b'\r' {
                saw_terminator = true;
                self.skip_lf = byte == b'\r';
                break;
            }
            saw_any = true;
            if stored > MAX_LOG_LINE_CHARS {
                continue;
            }
            decode_byte(&mut pending, byte, |ch| {
                if stored <= MAX_LOG_LINE_CHARS {
                    text.push(ch);
                    stored += 1;
                }
            });
        }
        if !pending.is_empty() && stored <= MAX_LOG_LINE_CHARS {
            // A pending prefix at EOF or a newline is one incomplete code point.
            text.push('\u{fffd}');
            stored += 1;
        }
        if !saw_any && !saw_terminator {
            return None;
        }
        Some(RawLogLine {
            text,
            truncated: stored > MAX_LOG_LINE_CHARS,
        })
    }
}

/// Feed one byte into a UTF-8 decoder, returning any completed characters
/// (invalid sequences yield U+FFFD, mirroring `errors="replace"`).
fn decode_byte(pending: &mut Vec<u8>, byte: u8, mut emit: impl FnMut(char)) {
    if pending.is_empty() && byte.is_ascii() {
        emit(char::from(byte));
        return;
    }
    pending.push(byte);
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                valid.chars().for_each(&mut emit);
                pending.clear();
                break;
            }
            Err(error) => match error.error_len() {
                None => {
                    // Incomplete multi-byte sequence; wait for more bytes.
                    // A valid prefix is at most 3 bytes, so reaching 4 here
                    // means the sequence can never complete.
                    if pending.len() >= 4 {
                        emit('\u{fffd}');
                        pending.clear();
                    }
                    break;
                }
                Some(bad) => {
                    emit('\u{fffd}');
                    let drop_count = bad.min(pending.len());
                    pending.drain(..drop_count);
                    if pending.is_empty() {
                        break;
                    }
                }
            },
        }
    }
}

/// Classification of one redacted log line, mirroring the worker's
/// `re_skip` / `re_download` / `re_error` / `re_warn` chain (in that order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLineKind {
    Skip,
    Download,
    Error,
    Warning,
    Other,
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// `\b(word|...)\b` case-insensitive, via exact word-token matching.
fn contains_word(text: &str, words: &[&str]) -> bool {
    let mut token = String::new();
    let flush = |token: &mut String| -> bool {
        let hit = words.iter().any(|word| token.eq_ignore_ascii_case(word));
        token.clear();
        hit
    };
    for ch in text.chars() {
        if is_word_char(ch) {
            token.push(ch);
        } else if flush(&mut token) {
            return true;
        }
    }
    flush(&mut token)
}

fn is_download_start(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some('/') => true,
        Some('.') => matches!(chars.next(), Some('/') | Some('\\')),
        Some('\\') => chars.next() == Some('\\'),
        Some(drive) if drive.is_ascii_alphabetic() => {
            chars.next() == Some(':') && matches!(chars.next(), Some('/') | Some('\\'))
        }
        _ => false,
    }
}

/// Classify one output line with the same precedence as `DownloadWorker.run`.
pub fn classify_log_line(text: &str) -> LogLineKind {
    if text.starts_with("# ") {
        LogLineKind::Skip
    } else if is_download_start(text) {
        LogLineKind::Download
    } else if contains_word(text, &["error", "exception", "traceback", "failed"]) {
        LogLineKind::Error
    } else if contains_word(text, &["warning", "warn"]) {
        LogLineKind::Warning
    } else {
        LogLineKind::Other
    }
}

/// Truncate like the Python worker: first `MAX_LOG_LINE_CHARS` characters
/// plus the marker, when the (redacted) line is over the bound.
pub fn truncate_log_line(text: &str, was_truncated: bool) -> String {
    if was_truncated || text.chars().count() > MAX_LOG_LINE_CHARS {
        let head: String = text.chars().take(MAX_LOG_LINE_CHARS).collect();
        format!("{head} ... [truncated]")
    } else {
        text.to_owned()
    }
}

/// Drain one child pipe to EOF on its own thread, reporting the bytes over
/// the channel tagged with which stream they came from.
pub(crate) fn spawn_pipe_collector<R: Read + Send + 'static>(
    reader: R,
    is_stdout: bool,
    sender: std::sync::mpsc::Sender<(bool, Vec<u8>)>,
) {
    thread::spawn(move || {
        let buf = gdl_core::capture_process_output(reader);
        let _ = sender.send((is_stdout, buf));
    });
}

/// `shutil.which` for the fixed external tool names used here (`7z`, ...):
/// `PATH` lookup with Windows `PATHEXT` candidates, executable files only.
pub fn which_command(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
            .split(';')
            .map(str::trim)
            .filter(|ext| !ext.is_empty())
            .map(|ext| {
                if ext.starts_with('.') {
                    ext.to_owned()
                } else {
                    format!(".{ext}")
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    for directory in std::env::split_paths(&path_var) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let direct = directory.join(name);
        if executable_file_available(&direct) {
            return Some(direct);
        }
        for ext in &extensions {
            let candidate = directory.join(format!("{name}{ext}"));
            if executable_file_available(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Shared child wrapper used by both worker kinds.
pub type SharedChild = Arc<ChildHolder>;

/// Reap a child that outlived its bounded termination window without
/// blocking the caller. Dropping an unreaped `Child` leaves a zombie on
/// POSIX and skips handle cleanup on Windows, so keep polling in the
/// background until the process finally exits.
pub fn reap_in_background(holder: SharedChild) {
    thread::spawn(
        move || {
            while holder.wait_timeout(Duration::from_secs(30)).is_none() {}
        },
    );
}

/// Wrap a `BufReader` over a pipe for the bounded line reader.
pub fn buffered_reader<R: Read>(reader: R) -> BufReader<R> {
    BufReader::new(reader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn python_repr_matches_cpython_quoting() {
        assert_eq!(python_repr_string("gallery-dl"), "'gallery-dl'");
        assert_eq!(python_repr_string("a'b"), "\"a'b\"");
        assert_eq!(python_repr_string("a\"b"), "'a\"b'");
        assert_eq!(python_repr_string(""), "''");
        assert_eq!(python_repr_string("a\\b"), r"'a\\b'");
        assert_eq!(python_repr_string("a\nb"), r"'a\nb'");
        assert_eq!(
            python_repr_list(&["gallery-dl".into(), "--password".into(), "a".into()]),
            "['gallery-dl', '--password', 'a']"
        );
    }

    #[test]
    fn exception_redaction_replaces_repr_tokens_only() {
        let argv = vec![
            "gallery-dl".into(),
            "--password".into(),
            "probe-secret".into(),
        ];
        let exc = "Command ['gallery-dl', '--password', 'probe-secret'] timed out after 1 seconds";
        let out = redact_exception_with_argv(exc, &argv);
        assert!(!out.contains("probe-secret"), "{out}");
        assert!(out.contains("***REDACTED***"), "{out}");
        // Short secret: the exact token 'a' is replaced, 'gallery-dl' is
        // not corrupted by a substring replacement.
        let argv = vec!["gallery-dl".into(), "--password".into(), "a".into()];
        let out = redact_exception_with_argv(
            "Command ['gallery-dl', '--password', 'a'] timed out after 1 seconds",
            &argv,
        );
        assert!(out.contains("gallery-dl"), "{out}");
        assert!(out.contains("***REDACTED***"), "{out}");
        assert!(!out.contains("'a'"), "{out}");
    }

    #[test]
    fn bounded_reader_splits_universal_newlines() {
        let mut reader = BoundedLineReader::new(Cursor::new(b"one\r\ntwo\rthree\nfour"));
        assert_eq!(reader.next_line().expect("one").text, "one");
        assert_eq!(reader.next_line().expect("two").text, "two");
        assert_eq!(reader.next_line().expect("three").text, "three");
        assert_eq!(reader.next_line().expect("four").text, "four");
        assert!(reader.next_line().is_none());
        let mut empty = BoundedLineReader::new(Cursor::new(b"\n"));
        assert_eq!(empty.next_line().expect("blank").text, "");
        assert!(empty.next_line().is_none());
    }

    #[test]
    fn bounded_reader_truncates_oversized_lines_and_drains_rest() {
        let payload = "X".repeat(MAX_LOG_LINE_CHARS * 8) + "\nshort\n";
        let mut reader = BoundedLineReader::new(Cursor::new(payload.into_bytes()));
        let first = reader.next_line().expect("oversized");
        assert!(first.truncated);
        assert_eq!(first.text.chars().count(), MAX_LOG_LINE_CHARS + 1);
        let second = reader.next_line().expect("after drain");
        assert_eq!(second.text, "short");
        assert!(!second.truncated);
        assert!(reader.next_line().is_none());
    }

    #[test]
    fn bounded_reader_replaces_invalid_utf8() {
        let mut reader = BoundedLineReader::new(Cursor::new(vec![b'a', 0xff, b'b', b'\n']));
        let line = reader.next_line().expect("line");
        assert_eq!(line.text, "a\u{fffd}b");
    }

    #[test]
    fn bounded_reader_counts_incomplete_utf8_at_the_character_limit() {
        let mut payload = "é".repeat(MAX_LOG_LINE_CHARS).into_bytes();
        payload.extend_from_slice(b"\xe2\x82\r\nnext\n");
        let mut reader = BoundedLineReader::new(Cursor::new(payload));
        let first = reader
            .next_line()
            .expect("line with an incomplete code point");
        assert!(first.truncated);
        assert_eq!(first.text.chars().count(), MAX_LOG_LINE_CHARS + 1);
        assert!(first.text.ends_with('\u{fffd}'));
        assert_eq!(reader.next_line().expect("next line").text, "next");
    }

    #[test]
    fn log_classification_matches_python_precedence() {
        assert_eq!(classify_log_line("# D:/Media/skip.jpg"), LogLineKind::Skip);
        assert_eq!(
            classify_log_line("D:/Media/error/one.jpg"),
            LogLineKind::Download
        );
        assert_eq!(
            classify_log_line("./Media/warning/two.jpg"),
            LogLineKind::Download
        );
        assert_eq!(
            classify_log_line("\\\\server\\share\\f.jpg"),
            LogLineKind::Download
        );
        assert_eq!(
            classify_log_line("/home/u/error.jpg"),
            LogLineKind::Download
        );
        assert_eq!(classify_log_line("an error occurred"), LogLineKind::Error);
        assert_eq!(
            classify_log_line("Traceback (most recent call last)"),
            LogLineKind::Error
        );
        assert_eq!(classify_log_line("a WARNING issued"), LogLineKind::Warning);
        assert_eq!(classify_log_line("errors plural here"), LogLineKind::Other);
        assert_eq!(classify_log_line("just noise"), LogLineKind::Other);
    }

    #[test]
    fn log_truncation_appends_marker_at_bound() {
        let long = "X".repeat(MAX_LOG_LINE_CHARS * 2);
        let out = truncate_log_line(&long, true);
        assert_eq!(
            out.chars().count(),
            MAX_LOG_LINE_CHARS + " ... [truncated]".len()
        );
        assert!(out.ends_with(" ... [truncated]"));
        assert_eq!(truncate_log_line("short", false), "short");
    }

    #[test]
    fn blocking_wait_returns_status_consumed_by_running_check() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "exit 0"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 0"]);
            command
        };
        let child = command.spawn().expect("spawn short-lived child");
        let holder = ChildHolder::new(child);
        let status = holder
            .wait_blocking_with(|| {
                thread::sleep(Duration::from_millis(20));
            })
            .expect("exit status retained");
        assert_eq!(status.code(), Some(0));
    }

    #[test]
    fn which_command_finds_no_missing_tool() {
        assert!(which_command("gdl-worker-definitely-not-a-real-tool-xyz").is_none());
    }
}
