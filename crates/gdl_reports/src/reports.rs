//! Non-GUI port of `gallery_dl_app/reports.py`.
//!
//! Qt widgets, file dialogs, message boxes and clipboard access stay with the
//! future GUI; this module keeps the underlying logic, message texts and
//! behaviour order, replacing Qt signals/QThread with `std::thread` plus
//! `std::sync::mpsc` channels and plain callbacks.
//!
//! Credentials are redacted before any text leaves this module, following
//! `redact_sensitive_text` / `redact_sensitive_database_text` from `gdl_core`.
//! All subprocess work is out of scope here; the only process-adjacent helper
//! is the injected opener used by [`open_app_data_dir`], which defaults to
//! `gdl_core::open_path` (an argument list, never a shell).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use gdl_core::{
    DownloadJob, JobResult, TextEncoding, atomic_write_text, atomic_write_text_with,
    classify_error, copy_until_cancelled, dependency_status, human_size, is_link_or_reparse,
    iter_tree_entries, jobs_to_database_text, read_text_safely, redact_sensitive_database_text,
    redact_sensitive_text, safe_expand_path, sanitize_spreadsheet_cell, timestamp_slug,
    unique_path,
};
use serde_json::Value;

/// Default entry limit for [`scan_output_tree`], mirroring Python's default.
pub const DEFAULT_SCAN_LIMIT: u64 = 200_000;

/// A dialog message in the shape the Python GUI shows with
/// `show_compact_message` / `QMessageBox`: title, body and level
/// (`"info"`, `"warning"` or `"error"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportMessage {
    pub title: String,
    pub message: String,
    pub level: String,
}

impl ReportMessage {
    pub fn new(
        title: impl Into<String>,
        message: impl Into<String>,
        level: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            level: level.into(),
        }
    }

    pub fn info(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(title, message, "info")
    }

    pub fn warning(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(title, message, "warning")
    }

    pub fn error(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(title, message, "error")
    }
}

/// Icon level used by the Python compact dialog: anything outside
/// `{"info", "warning", "error"}` falls back to `"info"`.
pub fn message_icon_level(level: &str) -> &'static str {
    match level {
        "warning" => "warning",
        "error" => "error",
        _ => "info",
    }
}

fn check_cancelled(stop_event: Option<&AtomicBool>, message: &str) -> io::Result<()> {
    if stop_event.is_some_and(|stop| stop.load(Ordering::SeqCst)) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            message.to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(PathBuf::from)
}

/// `Path.expanduser` equivalent (without `~user` lookup, like `gdl_core`).
fn expand_user_home(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        return home_dir().unwrap_or_else(|| path.to_path_buf());
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = raw.strip_prefix(prefix)
            && let Some(home) = home_dir()
        {
            return home.join(rest);
        }
    }
    path.to_path_buf()
}

fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
}

/// Strip `base` from `path`. On Windows the filesystem is case-insensitive,
/// so `C:\Users\X` and `c:\users\x` must compare equal like Python's
/// `WindowsPath`; a plain `strip_prefix` would silently stop excluding the
/// backup directory and nest previous archives into the new one.
#[cfg(windows)]
fn relative_under(path: &Path, base: &Path) -> Option<PathBuf> {
    let path_components: Vec<_> = path.components().collect();
    let base_components: Vec<_> = base.components().collect();
    if base_components.len() > path_components.len() {
        return None;
    }
    let matches = base_components.iter().zip(&path_components).all(|(a, b)| {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    });
    if !matches {
        return None;
    }
    Some(path_components[base_components.len()..].iter().collect())
}

#[cfg(not(windows))]
fn relative_under(path: &Path, base: &Path) -> Option<PathBuf> {
    path.strip_prefix(base).ok().map(Path::to_path_buf)
}

fn path_eq_ci(a: &Path, b: &Path) -> bool {
    relative_under(a, b).is_some_and(|rest| rest.as_os_str().is_empty())
        && relative_under(b, a).is_some_and(|rest| rest.as_os_str().is_empty())
}

#[cfg(windows)]
fn is_reparse_metadata(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_metadata(_metadata: &fs::Metadata) -> bool {
    false
}

fn zip_entry_name(relative: &Path) -> String {
    let name = relative.to_string_lossy().into_owned();
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_suffix() -> String {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    format!("{}.{nanos}.{counter}", std::process::id())
}

/// Create a fresh `.{target_name}.<unique>.tmp` file in `directory`.
fn create_temp_file(directory: &Path, target_name: &str) -> io::Result<(File, PathBuf)> {
    for _ in 0..64 {
        let candidate = directory.join(format!(".{target_name}.{}.tmp", temp_suffix()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => return Ok((file, candidate)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary file",
    ))
}

fn create_unique_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..64 {
        let candidate = parent.join(format!("{prefix}{}", temp_suffix()));
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary directory",
    ))
}

/// Return safe app-data files paired with stable archive-relative paths,
/// without nesting previous backups. See [`_app_data_backup_entries`].
pub fn _app_data_backup_entries(
    app_dir: &Path,
    backup_dir: &Path,
    target: &Path,
    stop_event: Option<&AtomicBool>,
) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let app_input = absolute_path(&expand_user_home(app_dir))?;
    let backup_input = absolute_path(&expand_user_home(backup_dir))?;
    let target_input = absolute_path(&expand_user_home(target))?;
    let backup_relative = relative_under(&backup_input, &app_input);
    let target_relative = relative_under(&target_input, &app_input);

    let mut entries: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut pending: Vec<(PathBuf, PathBuf)> = vec![(app_input, PathBuf::new())];
    while let Some((directory, relative_directory)) = pending.pop() {
        check_cancelled(stop_event, "backup cancelled")?;
        // A partial backup must fail instead of replacing a complete archive.
        for child in fs::read_dir(&directory)? {
            check_cancelled(stop_event, "backup cancelled")?;
            let child = child?;
            let relative = relative_directory.join(child.file_name());
            if path_eq_ci(&relative, Path::new(gdl_core::APP_RUNTIME_DIR)) {
                continue;
            }
            if target_relative
                .as_deref()
                .is_some_and(|target| path_eq_ci(relative.as_path(), target))
            {
                continue;
            }
            if let Some(backup_rel) = &backup_relative
                && relative_under(&relative, backup_rel).is_some()
            {
                continue;
            }
            let file_type = child.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let metadata = child.metadata()?;
            if is_reparse_metadata(&metadata) {
                continue;
            }
            if file_type.is_dir() {
                pending.push((child.path(), relative));
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            entries.push((child.path(), relative));
        }
    }
    Ok(entries)
}

/// Return safe app-data files without nesting previous backups.
pub fn app_data_backup_members(
    app_dir: &Path,
    backup_dir: &Path,
    target: &Path,
) -> io::Result<Vec<PathBuf>> {
    Ok(_app_data_backup_entries(app_dir, backup_dir, target, None)?
        .into_iter()
        .map(|(file, _relative)| file)
        .collect())
}

fn zip_options(uncompressed_size: u64) -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        // ZIP64 only when the entry can actually exceed 4 GiB: forcing it
        // on every entry produces archives older readers may reject.
        .large_file(uncompressed_size >= u64::from(u32::MAX))
}

fn write_zip_entries(
    tmp_file: File,
    entries: &[(PathBuf, PathBuf)],
    sqlite_paths: &[PathBuf],
    sqlite_sidecars: &[PathBuf],
    temporary_dir: &Path,
    stop_event: Option<&AtomicBool>,
) -> io::Result<()> {
    let mut archive = zip::ZipWriter::new(tmp_file);
    for (file, relative) in entries {
        check_cancelled(stop_event, "backup cancelled")?;
        if sqlite_sidecars.contains(relative) {
            continue;
        }
        if sqlite_paths.contains(relative) {
            _write_sqlite_backup(&mut archive, file, relative, temporary_dir, stop_event)?;
        } else {
            let size = fs::metadata(file)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            archive
                .start_file(zip_entry_name(relative), zip_options(size))
                .map_err(io::Error::other)?;
            copy_until_cancelled(File::open(file)?, &mut archive, || {
                stop_event.is_some_and(|stop| stop.load(Ordering::SeqCst))
            })?;
        }
    }
    check_cancelled(stop_event, "backup cancelled")?;
    archive.finish().map_err(io::Error::other)?;
    Ok(())
}

/// Create a ZIP atomically, preserving an existing target on failure.
pub fn write_app_data_backup(
    app_dir: &Path,
    backup_dir: &Path,
    target: &Path,
    stop_event: Option<&AtomicBool>,
) -> io::Result<()> {
    let target_path = expand_user_home(target);
    if let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let entries = _app_data_backup_entries(app_dir, backup_dir, &target_path, stop_event)?;
    let mut sqlite_paths: Vec<PathBuf> = Vec::new();
    for (file, relative) in &entries {
        check_cancelled(stop_event, "backup cancelled")?;
        let mut source = File::open(file)?;
        let mut magic = [0_u8; 16];
        match source.read_exact(&mut magic) {
            Ok(()) => {
                if magic == *b"SQLite format 3\0" {
                    sqlite_paths.push(relative.clone());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {}
            Err(error) => return Err(error),
        }
    }
    let sqlite_sidecars: Vec<PathBuf> = sqlite_paths
        .iter()
        .flat_map(|relative| {
            ["-wal", "-shm", "-journal"]
                .iter()
                .map(move |suffix| PathBuf::from(format!("{}{suffix}", relative.display())))
                .collect::<Vec<_>>()
        })
        .collect();
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let target_name = target_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("backup")
        .to_owned();
    let (tmp_file, tmp_path) = create_temp_file(&parent, &target_name)?;
    let result = write_zip_entries(
        tmp_file,
        &entries,
        &sqlite_paths,
        &sqlite_sidecars,
        &parent,
        stop_event,
    )
    .and_then(|()| {
        check_cancelled(stop_event, "backup cancelled")?;
        fs::rename(&tmp_path, &target_path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// Archive a consistent SQLite snapshot, incorporating committed WAL data.
pub fn _write_sqlite_backup<W: Write + io::Seek>(
    archive: &mut zip::ZipWriter<W>,
    source_path: &Path,
    relative: &Path,
    temporary_dir: &Path,
    stop_event: Option<&AtomicBool>,
) -> io::Result<()> {
    let folder = create_unique_dir(temporary_dir, ".sqlite-snapshot-")?;
    let result = (|| -> io::Result<()> {
        let snapshot = folder.join("snapshot.sqlite3");
        {
            let source = rusqlite::Connection::open_with_flags(
                source_path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .map_err(io::Error::other)?;
            let mut destination =
                rusqlite::Connection::open(&snapshot).map_err(io::Error::other)?;
            let backup = rusqlite::backup::Backup::new(&source, &mut destination)
                .map_err(io::Error::other)?;
            loop {
                check_cancelled(stop_event, "backup cancelled")?;
                match backup.step(256).map_err(io::Error::other)? {
                    rusqlite::backup::StepResult::Done => break,
                    // More / Busy / Locked (and any future non-terminal
                    // states): pause between pages like Python's sleep=0.05.
                    _ => thread::sleep(Duration::from_millis(50)),
                }
            }
            drop(backup);
            // A snapshot copied from a WAL database must restore without
            // depending on a separately copied WAL or shared-memory file.
            destination
                .execute_batch("PRAGMA journal_mode=DELETE")
                .map_err(io::Error::other)?;
        }
        check_cancelled(stop_event, "backup cancelled")?;
        let options = zip_options(
            fs::metadata(&snapshot)
                .map(|metadata| metadata.len())
                .unwrap_or(0),
        );
        archive
            .start_file(zip_entry_name(relative), options)
            .map_err(io::Error::other)?;
        copy_until_cancelled(File::open(&snapshot)?, archive, || {
            stop_event.is_some_and(|stop| stop.load(Ordering::SeqCst))
        })?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&folder);
    result
}

/// Result of [`scan_output_tree`], mirroring the Python dictionary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputScan {
    pub folder: PathBuf,
    pub files: u64,
    pub dirs: u64,
    pub total: u64,
    pub scanned: u64,
    pub capped: bool,
    pub scan_limit: u64,
    pub largest: Vec<(u64, PathBuf)>,
}

fn push_largest(heap: &mut Vec<(u64, String, PathBuf)>, entry: (u64, String, PathBuf)) {
    if heap.len() < 10 {
        heap.push(entry);
        return;
    }
    let smallest = heap
        .iter()
        .enumerate()
        .min_by(|left, right| {
            left.1
                .0
                .cmp(&right.1.0)
                .then_with(|| left.1.1.cmp(&right.1.1))
        })
        .map(|(index, _)| index);
    if let Some(index) = smallest
        && (entry.0, &entry.1) > (heap[index].0, &heap[index].1)
    {
        heap[index] = entry;
    }
}

/// Scan an output tree with bounded memory and cooperative cancellation.
pub fn scan_output_tree(
    folder: &Path,
    scan_limit: u64,
    stop_event: Option<&AtomicBool>,
) -> io::Result<OutputScan> {
    check_cancelled(stop_event, "scan cancelled")?;
    let mut total: u64 = 0;
    let mut files: u64 = 0;
    let mut dirs: u64 = 0;
    let mut scanned: u64 = 0;
    let mut capped = false;
    let mut largest_heap: Vec<(u64, String, PathBuf)> = Vec::new();
    let entries = iter_tree_entries(folder).map_err(io::Error::other)?;
    for item in entries {
        check_cancelled(stop_event, "scan cancelled")?;
        let (path, metadata) = item.map_err(io::Error::other)?;
        scanned += 1;
        if scanned > scan_limit {
            capped = true;
            break;
        }
        if is_link_or_reparse(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            dirs += 1;
        } else if metadata.is_file() {
            files += 1;
            let size = metadata.len();
            total += size;
            push_largest(
                &mut largest_heap,
                (size, path.to_string_lossy().into_owned(), path),
            );
        }
    }
    largest_heap.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    Ok(OutputScan {
        folder: folder.to_path_buf(),
        files,
        dirs,
        total,
        scanned: scanned.min(scan_limit),
        capped,
        scan_limit,
        largest: largest_heap
            .into_iter()
            .map(|(size, _name, path)| (size, path))
            .collect(),
    })
}

/// Scan with [`DEFAULT_SCAN_LIMIT`] and no cancellation flag.
pub fn scan_output_tree_default(folder: &Path) -> io::Result<OutputScan> {
    scan_output_tree(folder, DEFAULT_SCAN_LIMIT, None)
}

/// Error returned by a [`CancellableFileTask`] closure.
///
/// `Interrupted` mirrors Python's `InterruptedError`, which the Python task
/// runner swallows silently; `Failed` carries the exception text, which is
/// redacted before it is delivered as an outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileTaskError {
    Interrupted,
    Failed(String),
}

impl FileTaskError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl From<io::Error> for FileTaskError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::Interrupted {
            Self::Interrupted
        } else {
            Self::Failed(error.to_string())
        }
    }
}

impl From<String> for FileTaskError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for FileTaskError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// Outcome delivered through the channel, replacing the Qt `completed` and
/// `failed` signals. Cancellation delivers no outcome at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileTaskOutcome<T> {
    Completed(T),
    Failed(String),
}

fn classify_task_outcome<T>(
    result: Result<T, FileTaskError>,
    stop_event: &AtomicBool,
) -> Option<FileTaskOutcome<T>> {
    match result {
        Ok(value) => {
            if stop_event.load(Ordering::SeqCst) {
                None
            } else {
                Some(FileTaskOutcome::Completed(value))
            }
        }
        Err(FileTaskError::Interrupted) => None,
        Err(FileTaskError::Failed(message)) => {
            Some(FileTaskOutcome::Failed(redact_sensitive_text(&message)))
        }
    }
}

/// Run one filesystem task on the current thread, mirroring
/// `CancellableFileTask.run`: interrupted work and work stopped before
/// completion produce no outcome, failures are redacted.
pub fn run_file_task<F, T>(task: F, stop_event: &AtomicBool) -> Option<FileTaskOutcome<T>>
where
    F: FnOnce(&AtomicBool) -> Result<T, FileTaskError>,
{
    classify_task_outcome(task(stop_event), stop_event)
}

/// Run one filesystem-heavy callable on a background thread without blocking
/// the caller, replacing the Qt `QThread` subclass. Outcomes are delivered
/// through an `mpsc` channel instead of Qt signals.
pub struct CancellableFileTask<T> {
    stop_flag: std::sync::Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    receiver: Option<mpsc::Receiver<FileTaskOutcome<T>>>,
}

impl<T> CancellableFileTask<T> {
    pub fn start<F>(task: F) -> Self
    where
        F: FnOnce(std::sync::Arc<AtomicBool>) -> Result<T, FileTaskError> + Send + 'static,
        T: Send + 'static,
    {
        let (sender, receiver) = mpsc::channel();
        let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
        let thread_flag = std::sync::Arc::clone(&stop_flag);
        let handle = thread::spawn(move || {
            let outcome =
                classify_task_outcome(task(std::sync::Arc::clone(&thread_flag)), &thread_flag);
            if let Some(outcome) = outcome {
                let _ = sender.send(outcome);
            }
        });
        Self {
            stop_flag,
            handle: Some(handle),
            receiver: Some(receiver),
        }
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop_flag.load(Ordering::SeqCst)
    }

    pub fn is_running(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    pub fn join(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn try_outcome(&mut self) -> Option<FileTaskOutcome<T>> {
        self.receiver
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok())
    }

    /// Join the worker thread and return its outcome, if any was delivered.
    pub fn wait_outcome(&mut self) -> Option<FileTaskOutcome<T>> {
        self.join();
        self.receiver
            .as_ref()
            .and_then(|receiver| receiver.recv().ok())
    }

    pub fn take_receiver(&mut self) -> Option<mpsc::Receiver<FileTaskOutcome<T>>> {
        self.receiver.take()
    }
}

/// Accept generated autosaves even when the queue text is intentionally empty.
pub fn is_restorable_autosave(data: &Value) -> bool {
    data.as_object()
        .is_some_and(|object| object.contains_key("schema") || object.contains_key("commands"))
}

/// Outcome of [`load_autosave_silently`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutosaveOutcome {
    Missing,
    IgnoredNotFile,
    ReadFailed,
    Quarantined { bad_path: PathBuf },
    QuarantineFailed,
    NotRestorable,
    Restored,
    RestoreFailed,
}

/// Parse the autosave file at `path` and hand restorable data to `apply`.
///
/// Parse and apply are separated on purpose (see the Python original): a
/// corrupt FILE is quarantined to a unique `.bad_<timestamp>` sibling, while
/// a read failure keeps the file intact for retry and an apply failure keeps
/// it intact without quarantining perfectly valid JSON. Log lines are
/// delivered through `on_log` with the exact Python texts.
pub fn load_autosave_silently(
    path: &Path,
    apply: &mut dyn FnMut(&Value) -> Result<(), String>,
    on_log: &mut dyn FnMut(&str),
) -> AutosaveOutcome {
    if !path.exists() {
        return AutosaveOutcome::Missing;
    }
    if !path.is_file() {
        // Never quarantine/move a directory that merely occupies the
        // autosave filename. It is not a corrupt autosave file and may
        // contain unrelated user data.
        on_log(&format!(
            "[autosave] ignored path that is not a file: {}",
            path.display()
        ));
        return AutosaveOutcome::IgnoredNotFile;
    }
    let raw = match read_text_safely(path) {
        Ok(raw) => raw,
        Err(error) => {
            // A lock, size limit, or decoding failure says nothing about JSON
            // validity. Preserve the original for retry or manual recovery.
            on_log(&format!(
                "[autosave] read failed (file kept intact): {}",
                redact_sensitive_text(&error)
            ));
            return AutosaveOutcome::ReadFailed;
        }
    };
    let data: Value = match serde_json::from_str(&raw) {
        Ok(data) => data,
        Err(error) => {
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("autosave_session.json");
            let bad =
                unique_path(path.with_file_name(format!("{file_name}.bad_{}", timestamp_slug())));
            return match fs::rename(path, &bad) {
                Ok(()) => {
                    on_log(&format!(
                        "[autosave] ignored corrupt autosave and moved it to: {} ({error})",
                        bad.display()
                    ));
                    AutosaveOutcome::Quarantined { bad_path: bad }
                }
                Err(_) => AutosaveOutcome::QuarantineFailed,
            };
        }
    };
    if !is_restorable_autosave(&data) {
        return AutosaveOutcome::NotRestorable;
    }
    match apply(&data) {
        Ok(()) => AutosaveOutcome::Restored,
        Err(error) => {
            on_log(&format!(
                "[autosave] restore failed (file kept intact): {error}"
            ));
            AutosaveOutcome::RestoreFailed
        }
    }
}

/// A message prepared for display: title and body translated (when the
/// Indonesian UI is active) and, for the body, redacted first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedMessage {
    pub title: String,
    pub message: String,
    pub level: String,
}

impl PreparedMessage {
    pub fn icon_level(&self) -> &'static str {
        message_icon_level(&self.level)
    }
}

/// Which dialog shape the Python `show_scroll_message` would pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessagePresentation {
    Compact,
    Scroll,
}

fn translate_pairs_lookup<'a>(pairs: &'a [(&'a str, &'a str)], raw: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(source, _)| *source == raw)
        .map(|(_, target)| *target)
}

/// Merged translation map: `dialog_pairs` override `pairs`, mirroring the
/// Python `{**pairs, **dialog_pairs}` merge order.
fn merged_translation_pairs<'a>(pairs: &'a [(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut merged: Vec<(&'a str, &'a str)> = pairs.to_vec();
    for (source, target) in DIALOG_TRANSLATION_PAIRS {
        if let Some(slot) = merged.iter_mut().find(|(existing, _)| existing == source) {
            slot.1 = target;
        } else {
            merged.push((source, target));
        }
    }
    merged
}

/// Translate common runtime dialog text when Indonesian UI is active.
pub fn ui_translate_text(
    text: &str,
    indonesian: bool,
    translation_pairs: &[(&str, &str)],
) -> String {
    if !indonesian {
        return text.to_owned();
    }
    let raw = text;
    // Python checks the caller's pairs first, then the dialog pairs; the
    // merged table is only for the longest-prefix loop.
    if let Some(translated) = translate_pairs_lookup(translation_pairs, raw) {
        return translated.to_owned();
    }
    if let Some(translated) = translate_pairs_lookup(DIALOG_TRANSLATION_PAIRS, raw) {
        return translated.to_owned();
    }
    // Translate common prefixes while keeping dynamic file paths/details.
    let mut by_length: Vec<(&str, &str)> = merged_translation_pairs(translation_pairs);
    by_length.sort_by_key(|item| std::cmp::Reverse(item.0.chars().count()));
    for (source, target) in by_length {
        if raw.starts_with(&format!("{source}\n")) || raw.starts_with(&format!("{source}:")) {
            return raw.replacen(source, target, 1);
        }
    }
    raw.to_owned()
}

/// Prepare a compact dialog message: translate the title, redact then
/// translate the body (defense in depth at the final user-visible sink).
pub fn prepare_compact_message(
    title: &str,
    message: &str,
    level: &str,
    indonesian: bool,
    translation_pairs: &[(&str, &str)],
) -> PreparedMessage {
    PreparedMessage {
        title: ui_translate_text(title, indonesian, translation_pairs),
        message: ui_translate_text(
            &redact_sensitive_text(message),
            indonesian,
            translation_pairs,
        ),
        level: level.to_owned(),
    }
}

/// Prepare a scrollable dialog message and decide whether the Python code
/// would shrink it to the compact dialog (`len < 700` and no newline in the
/// first 120 characters).
pub fn prepare_scroll_message(
    title: &str,
    message: &str,
    level: &str,
    indonesian: bool,
    translation_pairs: &[(&str, &str)],
) -> (PreparedMessage, MessagePresentation) {
    let prepared = prepare_compact_message(title, message, level, indonesian, translation_pairs);
    let presentation = if prepared.message.chars().count() < 700
        && !prepared
            .message
            .chars()
            .take(120)
            .collect::<String>()
            .contains('\n')
    {
        MessagePresentation::Compact
    } else {
        MessagePresentation::Scroll
    };
    (prepared, presentation)
}

/// Write text to a user-chosen path with clear error reporting, keeping an
/// existing export intact if the write is interrupted halfway. Returns
/// whether the file was saved; success logs `[export] saved: <path>` and
/// failure reports `"<title> failed"` with `Could not write file:` details.
pub fn safe_write_file(
    path: &Path,
    text: &str,
    title: &str,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Err(error) = fs::create_dir_all(parent)
    {
        on_message(&ReportMessage::error(
            format!("{title} failed"),
            format!("Could not write file:\n{}\n\n{error}", path.display()),
        ));
        return false;
    }
    match atomic_write_text(path, text) {
        Ok(()) => {
            on_log(&format!("[export] saved: {}", path.display()));
            true
        }
        Err(error) => {
            on_message(&ReportMessage::error(
                format!("{title} failed"),
                format!("Could not write file:\n{}\n\n{error}", path.display()),
            ));
            false
        }
    }
}

fn failed_export_indices(
    jobs_len: usize,
    failed: &BTreeSet<usize>,
    stopped: &BTreeSet<usize>,
    cancelled: &BTreeSet<usize>,
) -> Vec<usize> {
    let unique: BTreeSet<usize> = failed
        .iter()
        .chain(stopped.iter())
        .chain(cancelled.iter())
        .copied()
        .collect();
    let mut indices: Vec<usize> = unique
        .into_iter()
        .filter(|index| *index < jobs_len)
        .collect();
    indices.sort_unstable();
    indices
}

/// Text content of the failed/stopped/cancelled export, redacted at the
/// database-text boundary. `None` when there is nothing to export.
pub fn export_failed_text(
    jobs: &[DownloadJob],
    failed: &BTreeSet<usize>,
    stopped: &BTreeSet<usize>,
    cancelled: &BTreeSet<usize>,
) -> Option<String> {
    let indices = failed_export_indices(jobs.len(), failed, stopped, cancelled);
    if indices.is_empty() {
        return None;
    }
    let selected: Vec<DownloadJob> = indices.iter().map(|&index| jobs[index].clone()).collect();
    Some(redact_sensitive_database_text(&jobs_to_database_text(
        &selected,
    )))
}

/// Write the failed/stopped/cancelled export to `path`.
pub fn write_failed_export(
    path: &Path,
    jobs: &[DownloadJob],
    failed: &BTreeSet<usize>,
    stopped: &BTreeSet<usize>,
    cancelled: &BTreeSet<usize>,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    match export_failed_text(jobs, failed, stopped, cancelled) {
        Some(text) => safe_write_file(path, &text, "Export failed", on_log, on_message),
        None => {
            on_message(&ReportMessage::info(
                "Export failed",
                "No failed/stopped/cancelled jobs.",
            ));
            false
        }
    }
}

/// Text content of the combined-logs export, redacted again at the file
/// boundary.
pub fn export_logs_text(log_lines: &[String]) -> String {
    redact_sensitive_database_text(&log_lines.join("\n"))
}

/// Write the combined logs to `path`.
pub fn write_logs_export(
    path: &Path,
    log_lines: &[String],
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    let text = export_logs_text(log_lines);
    safe_write_file(path, &text, "Export logs", on_log, on_message)
}

/// Text content of the TXT queue export, redacted at the file boundary.
pub fn export_txt_text(plain_text: &str) -> String {
    redact_sensitive_database_text(plain_text)
}

/// Write the current queue text to `path`.
pub fn write_txt_export(
    path: &Path,
    plain_text: &str,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    let text = export_txt_text(plain_text);
    safe_write_file(path, &text, "Export TXT", on_log, on_message)
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// Outcome of building the HTML error report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorReportOutcome {
    NoResults,
    NoErrors,
    Html(String),
}

/// Build the HTML error report document from job results, skipping `done`
/// results and stale indices that outlived a shrunken job list.
pub fn error_report_html(
    jobs: &[DownloadJob],
    results: &BTreeMap<usize, JobResult>,
) -> ErrorReportOutcome {
    if results.is_empty() {
        return ErrorReportOutcome::NoResults;
    }
    let mut rows: Vec<String> = Vec::new();
    for (index, result) in results {
        if result.status == "done" {
            continue;
        }
        let Some(job) = jobs.get(*index) else {
            continue;
        };
        let safe_url = redact_sensitive_text(&job.url);
        let safe_message = redact_sensitive_text(&result.message);
        rows.push(format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><pre>{}</pre></td></tr>",
            index + 1,
            html_escape(&result.status),
            html_escape(classify_error(&result.message)),
            html_escape(&safe_url),
            html_escape(&safe_message),
        ));
    }
    if rows.is_empty() {
        return ErrorReportOutcome::NoErrors;
    }
    let doc = format!(
        "<html><body><h1>Gallery-DL Error Report</h1><table border='1' cellspacing='0' cellpadding='6'><tr><th>#</th><th>Status</th><th>Type</th><th>URL</th><th>Message</th></tr>{}</table></body></html>",
        rows.join("\n")
    );
    ErrorReportOutcome::Html(doc)
}

/// Write the HTML error report to `path`, or report why there is none.
pub fn write_error_report(
    path: &Path,
    jobs: &[DownloadJob],
    results: &BTreeMap<usize, JobResult>,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    match error_report_html(jobs, results) {
        ErrorReportOutcome::NoResults => {
            on_message(&ReportMessage::info("Error report", "No results yet."));
            false
        }
        ErrorReportOutcome::NoErrors => {
            on_message(&ReportMessage::info("Error report", "No errors to report."));
            false
        }
        ErrorReportOutcome::Html(doc) => {
            safe_write_file(path, &doc, "Error report", on_log, on_message)
        }
    }
}

/// Counted log categories, in the Python `analyze_log_lines` order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogLineCounts {
    pub network: i64,
    pub auth_cookies: i64,
    pub not_found: i64,
    pub config: i64,
    pub path: i64,
    pub rate_limit: i64,
    pub unknown: i64,
    pub warnings: i64,
    pub errors: i64,
}

impl LogLineCounts {
    /// Ordered `(name, count)` pairs exactly as the Python dict iterates.
    pub fn as_pairs(&self) -> [(&'static str, i64); 9] {
        [
            ("network", self.network),
            ("auth/cookies", self.auth_cookies),
            ("not-found", self.not_found),
            ("config", self.config),
            ("path", self.path),
            ("rate-limit", self.rate_limit),
            ("unknown", self.unknown),
            ("warnings", self.warnings),
            ("errors", self.errors),
        ]
    }

    fn increment(&mut self, category: &str) {
        match category {
            "network" => self.network += 1,
            "auth/cookies" => self.auth_cookies += 1,
            "not-found" => self.not_found += 1,
            "config" => self.config += 1,
            "path" => self.path += 1,
            "rate-limit" => self.rate_limit += 1,
            _ => self.unknown += 1,
        }
    }
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn contains_word(text: &str, word: &str) -> bool {
    let mut offset = 0;
    while let Some(position) = text[offset..].find(word) {
        let index = offset + position;
        let before_ok = text[..index]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let after = index + word.len();
        let after_ok = text[after..]
            .chars()
            .next()
            .is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        offset = index + text[index..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn strip_worker_prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() < 4 || bytes[0] != b'[' || bytes[1] != b'W' {
        return line;
    }
    let mut index = 2;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 2 || index >= bytes.len() || bytes[index] != b']' {
        return line;
    }
    line[index + 1..].trim_start()
}

fn is_path_like_message(message: &str) -> bool {
    let bytes = message.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    message.starts_with('/')
        || message.starts_with("\\\\")
        || message.starts_with("./")
        || message.starts_with(".\\")
        || message.starts_with("# ")
}

/// Classify combined log lines by likely error type.
///
/// Transfer output (paths/filenames) and `[input]`/`[queue]`/`[PROGRESS]`/
/// `[DONE]` lines are not diagnostics and are skipped, matching the Python
/// worker path shape.
pub fn analyze_log_lines<S: AsRef<str>>(log_lines: &[S]) -> LogLineCounts {
    let mut counts = LogLineCounts::default();
    for line in log_lines {
        let message = strip_worker_prefix(line.as_ref()).trim();
        if is_path_like_message(message) {
            continue;
        }
        if message.starts_with("[input]")
            || message.starts_with("[queue]")
            || message.starts_with("[PROGRESS]")
            || message.starts_with("[DONE]")
        {
            continue;
        }
        let lower = message.to_lowercase();
        if contains_word(&lower, "warning")
            || contains_word(&lower, "warn")
            || message.contains('⚠')
        {
            counts.warnings += 1;
        }
        if contains_word(&lower, "error")
            || contains_word(&lower, "failed")
            || contains_word(&lower, "traceback")
            || contains_word(&lower, "exception")
            || message.contains('❌')
        {
            counts.errors += 1;
            counts.increment(classify_error(message));
        }
    }
    counts
}

/// `"name: count"` lines joined by newlines, as shown by the log analyzer.
pub fn log_analyzer_text(counts: &LogLineCounts) -> String {
    counts
        .as_pairs()
        .iter()
        .map(|(name, count)| format!("{name}: {count}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Free/total/used bytes for one probed directory (`shutil.disk_usage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskUsage {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

/// Report disk usage for `path` (a directory on the target drive).
pub fn disk_usage(path: &Path) -> io::Result<DiskUsage> {
    #[cfg(windows)]
    {
        windows_disk_usage(path)
    }
    #[cfg(unix)]
    {
        unix_disk_usage(path)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "disk usage is not supported on this platform",
        ))
    }
}

#[cfg(windows)]
fn windows_disk_usage(path: &Path) -> io::Result<DiskUsage> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free_available: u64 = 0;
    let mut total: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut free_available,
            &raw mut total,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(DiskUsage {
        total,
        used: total.saturating_sub(free_available),
        // shutil.disk_usage().free reports space available to this caller,
        // which can differ from filesystem-wide free space under quotas.
        free: free_available,
    })
}

#[cfg(unix)]
fn unix_disk_usage(path: &Path) -> io::Result<DiskUsage> {
    use std::ffi::CString;

    let c_path = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &raw mut stats) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Widen each field before multiplying: on 32-bit Unix targets these are
    // u32 and the product would saturate at ~4 GiB.
    let total = u64::from(stats.f_blocks).saturating_mul(u64::from(stats.f_frsize));
    // shutil.disk_usage().free is the space available to this caller.
    let free = u64::from(stats.f_bavail).saturating_mul(u64::from(stats.f_frsize));
    Ok(DiskUsage {
        total,
        used: total
            .saturating_sub(u64::from(stats.f_bfree).saturating_mul(u64::from(stats.f_frsize))),
        free,
    })
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut probe = path.to_path_buf();
    loop {
        if probe.exists() {
            return probe;
        }
        match probe.parent() {
            // Python stops at `Path(".")`, which exists; an empty parent for
            // a relative path must probe the current directory, not "".
            Some(parent) if parent != probe => {
                if parent.as_os_str().is_empty() {
                    if probe.as_path() == Path::new(".") {
                        return probe;
                    }
                    probe = PathBuf::from(".");
                } else {
                    probe = parent.to_path_buf();
                }
            }
            _ => return probe,
        }
    }
}

/// Output-disk probe result, mirroring the Python `diagnostic_data` dict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskProbe {
    Ok {
        path: String,
        exists: bool,
        capacity_checked_at: String,
        free: u64,
        total: u64,
        used: u64,
    },
    Failed {
        path: String,
        error: String,
    },
}

fn python_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

fn python_repr_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

impl DiskProbe {
    /// Python `str(dict)` representation, as interpolated by the original
    /// `diagnostic_html` template (`esc(data['output'])`).
    pub fn python_repr(&self) -> String {
        match self {
            Self::Ok {
                path,
                exists,
                capacity_checked_at,
                free,
                total,
                used,
            } => format!(
                "{{'path': {}, 'exists': {}, 'capacity_checked_at': {}, 'free': {free}, 'total': {total}, 'used': {used}, 'ok': True}}",
                python_repr_string(path),
                python_bool(*exists),
                python_repr_string(capacity_checked_at),
            ),
            Self::Failed { path, error } => format!(
                "{{'path': {}, 'ok': False, 'error': {}}}",
                python_repr_string(path),
                python_repr_string(error),
            ),
        }
    }
}

fn probe_output_disk(out_path: &Path) -> DiskProbe {
    let path_string = out_path.display().to_string();
    if out_path.exists() && !out_path.is_dir() {
        return DiskProbe::Failed {
            path: path_string.clone(),
            error: format!("Output path is not a directory: {path_string}"),
        };
    }
    let probe = existing_ancestor(out_path);
    if !probe.is_dir() {
        return DiskProbe::Failed {
            path: path_string.clone(),
            error: format!("No existing parent directory for: {path_string}"),
        };
    }
    match disk_usage(&probe) {
        Ok(usage) => DiskProbe::Ok {
            path: path_string,
            exists: out_path.is_dir(),
            capacity_checked_at: probe.display().to_string(),
            free: usage.free,
            total: usage.total,
            used: usage.used,
        },
        Err(error) => DiskProbe::Failed {
            path: path_string,
            error: error.to_string(),
        },
    }
}

/// Snapshot of GUI state fields consumed by `diagnostic_data`.
#[derive(Clone, Debug)]
pub struct DiagnosticInput<'a> {
    pub output_text: &'a str,
    pub config_path: Option<&'a str>,
    pub gallery_dl_command: Option<&'a str>,
    pub jobs: usize,
    pub done: usize,
    pub failed: usize,
    pub stopped: usize,
    pub cancelled: usize,
    pub workers: i64,
    pub cookies_browser: &'a str,
    pub retries: i64,
    pub audit_mode: bool,
    pub compact_mode: bool,
    pub log_lines: &'a [String],
}

/// Diagnostic data collected for the audit HTML report.
#[derive(Clone, Debug, PartialEq)]
pub struct DiagnosticData {
    pub app: String,
    pub time: String,
    pub platform: String,
    pub python: String,
    pub gallery_dl_command: String,
    pub config_path: String,
    pub config_state: String,
    pub output: DiskProbe,
    pub jobs: usize,
    pub done: usize,
    pub failed: usize,
    pub stopped: usize,
    pub cancelled: usize,
    pub workers: i64,
    pub cookies_browser: String,
    pub retries: i64,
    pub audit_mode: bool,
    pub compact_mode: bool,
    pub dependencies: BTreeMap<String, bool>,
    pub log_summary: LogLineCounts,
}

fn platform_string() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn runtime_string() -> String {
    format!("Rust {} ({})", env!("CARGO_PKG_VERSION"), platform_string())
}

/// Collect diagnostic data, probing the output disk without creating a
/// missing output directory.
pub fn diagnostic_data(input: &DiagnosticInput<'_>) -> DiagnosticData {
    let time = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    diagnostic_data_with(
        input,
        dependency_status(),
        time,
        platform_string(),
        runtime_string(),
    )
}

/// [`diagnostic_data`] with the dependency probe and stamps supplied by the
/// caller (used by tests and by embedders that collect them separately).
pub fn diagnostic_data_with(
    input: &DiagnosticInput<'_>,
    deps: BTreeMap<String, bool>,
    time: String,
    platform: String,
    python: String,
) -> DiagnosticData {
    let out_path = safe_expand_path(input.output_text);
    let output = probe_output_disk(&out_path);

    let config_state = match input.config_path.filter(|value| !value.is_empty()) {
        Some(config) => {
            let expanded = safe_expand_path(config);
            if expanded.is_file() {
                "file"
            } else if expanded.exists() {
                "invalid path"
            } else {
                "missing"
            }
        }
        None => "not detected",
    };

    DiagnosticData {
        app: "GdlScrape".to_owned(),
        time,
        platform,
        python,
        gallery_dl_command: redact_sensitive_text(
            input
                .gallery_dl_command
                .filter(|value| !value.is_empty())
                .unwrap_or("not found"),
        ),
        config_path: input
            .config_path
            .filter(|value| !value.is_empty())
            .unwrap_or("not detected")
            .to_owned(),
        config_state: config_state.to_owned(),
        output,
        jobs: input.jobs,
        done: input.done,
        failed: input.failed,
        stopped: input.stopped,
        cancelled: input.cancelled,
        workers: input.workers,
        cookies_browser: input.cookies_browser.to_owned(),
        retries: input.retries,
        audit_mode: input.audit_mode,
        compact_mode: input.compact_mode,
        dependencies: deps,
        log_summary: analyze_log_lines(input.log_lines),
    }
}

/// Render the audit HTML report exactly as the Python template does.
pub fn diagnostic_html(
    data: &DiagnosticData,
    jobs: &[DownloadJob],
    results: &BTreeMap<usize, JobResult>,
) -> String {
    let dep_rows: String = data
        .dependencies
        .iter()
        .map(|(name, status)| {
            format!(
                "<tr><td>{}</td><td>{}</td></tr>",
                html_escape(name),
                if *status { "OK" } else { "MISSING" }
            )
        })
        .collect();
    let log_rows: String = data
        .log_summary
        .as_pairs()
        .iter()
        .map(|(name, count)| {
            format!(
                "<tr><td>{}</td><td>{}</td></tr>",
                html_escape(name),
                html_escape(&count.to_string())
            )
        })
        .collect();
    let mut result_rows: Vec<String> = Vec::new();
    for (index, result) in results {
        let Some(job) = jobs.get(*index) else {
            continue;
        };
        result_rows.push(format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><pre>{}</pre></td></tr>",
            index + 1,
            html_escape(&job.service),
            html_escape(&job.ident),
            html_escape(&result.status),
            html_escape(classify_error(&result.message)),
            html_escape(&redact_sensitive_text(&result.message)),
        ));
    }
    let result_rows = if result_rows.is_empty() {
        "<tr><td colspan='6'>No results yet.</td></tr>".to_owned()
    } else {
        result_rows.join("")
    };
    format!(
        "<!doctype html>\n<html><head><meta charset='utf-8'><title>GdlScrape Audit Report</title>\n<style>body{{font-family:Arial,sans-serif;margin:24px;line-height:1.45}}table{{border-collapse:collapse;width:100%;margin:12px 0}}td,th{{border:1px solid #ccc;padding:6px;vertical-align:top}}pre{{white-space:pre-wrap;max-width:720px}}.ok{{color:#198754}}.warn{{color:#b26a00}}</style></head>\n<body><h1>GdlScrape Audit Report</h1>\n<p><b>Created:</b> {}</p>\n<h2>Environment</h2><table>\n<tr><th>Item</th><th>Value</th></tr>\n<tr><td>Platform</td><td>{}</td></tr>\n<tr><td>Python</td><td>{}</td></tr>\n<tr><td>gallery-dl command</td><td>{}</td></tr>\n<tr><td>Config</td><td>{} ({})</td></tr>\n<tr><td>GUI default output</td><td>{}</td></tr>\n</table>\n<h2>Queue Summary</h2><table><tr><th>Jobs</th><th>Done</th><th>Failed</th><th>Stopped</th><th>Cancelled</th></tr>\n<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr></table>\n<h2>Dependencies</h2><table><tr><th>Dependency</th><th>Status</th></tr>{}</table>\n<h2>Log Analyzer</h2><table><tr><th>Type</th><th>Count</th></tr>{}</table>\n<h2>Results</h2><table><tr><th>#</th><th>Service</th><th>ID</th><th>Status</th><th>Error Type</th><th>Message</th></tr>{}</table>\n</body></html>",
        html_escape(&data.time),
        html_escape(&data.platform),
        html_escape(&data.python),
        html_escape(&data.gallery_dl_command),
        html_escape(&data.config_path),
        html_escape(&data.config_state),
        html_escape(&data.output.python_repr()),
        data.jobs,
        data.done,
        data.failed,
        data.stopped,
        data.cancelled,
        dep_rows,
        log_rows,
        result_rows,
    )
}

/// Write a generated audit report, mirroring `export_audit_report`: prepare
/// the app-data dir first, generate the HTML (any failure is reported
/// without writing), then save and log `[audit] exported: <path>`.
pub fn export_audit_report(
    path: &Path,
    generate: impl FnOnce() -> Result<String, String>,
    prepare_app_data: &dyn Fn() -> io::Result<PathBuf>,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    if let Err(error) = prepare_app_data() {
        on_message(&ReportMessage::error(
            "Export audit HTML failed",
            redact_sensitive_text(&error.to_string()),
        ));
        return false;
    }
    let report = match generate() {
        Ok(report) => report,
        Err(error) => {
            on_message(&ReportMessage::error(
                "Export audit HTML failed",
                redact_sensitive_text(&error),
            ));
            return false;
        }
    };
    write_audit_report(path, &report, on_log, on_message)
}

/// Save an already-generated audit report and log the export on success.
pub fn write_audit_report(
    path: &Path,
    report: &str,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    if safe_write_file(path, report, "Export audit HTML", on_log, on_message) {
        on_log(&format!("[audit] exported: {}", path.display()));
        true
    } else {
        false
    }
}

/// CSV text of the error summary: header plus one row per non-done result
/// with a live job index. Service/ident cells are spreadsheet-sanitized;
/// URL and message are redacted first, then sanitized.
pub fn error_summary_csv_text(
    jobs: &[DownloadJob],
    results: &BTreeMap<usize, JobResult>,
) -> String {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    let _ = writer.write_record([
        "row",
        "status",
        "error_type",
        "service",
        "id",
        "url",
        "return_code",
        "message",
    ]);
    for (index, result) in results {
        if result.status == "done" {
            continue;
        }
        let Some(job) = jobs.get(*index) else {
            continue;
        };
        let _ = writer.write_record([
            (index + 1).to_string(),
            result.status.clone(),
            classify_error(&result.message).to_owned(),
            sanitize_spreadsheet_cell(&job.service),
            sanitize_spreadsheet_cell(&job.ident),
            sanitize_spreadsheet_cell(&redact_sensitive_text(&job.url)),
            result.rc.map_or_else(String::new, |code| code.to_string()),
            sanitize_spreadsheet_cell(&redact_sensitive_text(&result.message)),
        ]);
    }
    String::from_utf8_lossy(&writer.into_inner().unwrap_or_default()).into_owned()
}

/// Write the error summary CSV (UTF-8 BOM, untranslated `\r\n` endings) and
/// log `[report] error CSV exported: <path>` on success.
pub fn write_error_summary_csv(
    path: &Path,
    jobs: &[DownloadJob],
    results: &BTreeMap<usize, JobResult>,
    on_log: &mut dyn FnMut(&str),
    on_message: &mut dyn FnMut(&ReportMessage),
) -> bool {
    if results.is_empty() {
        on_message(&ReportMessage::info("Export Error CSV", "No results yet."));
        return false;
    }
    let text = error_summary_csv_text(jobs, results);
    match atomic_write_text_with(path, &text, TextEncoding::Utf8Bom, Some(""), None) {
        Ok(()) => {
            on_log(&format!("[report] error CSV exported: {}", path.display()));
            true
        }
        Err(error) => {
            on_message(&ReportMessage::error(
                "Export Error CSV failed",
                format!("Could not write file:\n{}\n\n{error}", path.display()),
            ));
            false
        }
    }
}

/// Flip audit mode and produce the exact dialog/log texts. The caller owns
/// the autosave side effect, as in the Python mixin.
pub fn toggle_audit_mode(current: bool, indonesian: bool) -> (bool, ReportMessage, String) {
    let enabled = !current;
    let state = if indonesian {
        if enabled { "AKTIF" } else { "MATI" }
    } else if enabled {
        "ON"
    } else {
        "OFF"
    };
    let message = ReportMessage::info("Audit Mode", format!("Audit Mode: {state}"));
    let log_line = format!(
        "[audit] audit mode {}",
        if enabled { "enabled" } else { "disabled" }
    );
    (enabled, message, log_line)
}

/// Inputs for the preflight audit (`run_preflight_audit`).
#[derive(Clone, Debug)]
pub struct PreflightInput<'a> {
    pub output_text: &'a str,
    pub jobs: &'a [DownloadJob],
    pub indices: &'a [usize],
    pub gallery_dl_command: Option<&'a str>,
    pub workers: i64,
}

#[cfg(windows)]
fn disk_root_key(path: &Path) -> String {
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        return prefix.as_os_str().to_string_lossy().to_lowercase();
    }
    path.to_string_lossy().to_lowercase()
}

#[cfg(not(windows))]
fn disk_root_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Collect preflight issues in the Python order: create the GUI default
/// output folder, check every drive the run will write to (deduplicated,
/// at most 8 roots including the default output), then command/worker sanity.
pub fn preflight_audit_issues(input: &PreflightInput<'_>) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    let out = safe_expand_path(input.output_text);
    roots.push((out.display().to_string(), out.clone()));
    for index in input.indices {
        let dest = input.jobs.get(*index).map_or("-", |job| job.dest.as_str());
        if !dest.is_empty() && dest != "-" {
            let expanded = safe_expand_path(dest);
            let key = disk_root_key(&expanded);
            if !roots.iter().any(|(existing, _)| *existing == key) {
                roots.push((key, expanded));
            }
        }
        if roots.len() >= 8 {
            break;
        }
    }
    if let Err(error) = fs::create_dir_all(&out) {
        issues.push(format!("Output folder problem: {error}"));
    }
    for (_key, path) in &roots {
        if path.exists() && !path.is_dir() {
            issues.push(format!(
                "Destination is not a directory: {}",
                path.display()
            ));
            continue;
        }
        let probe = existing_ancestor(path);
        let reachable = probe.is_dir();
        match reachable.then(|| disk_usage(&probe)) {
            Some(Ok(usage)) => {
                if usage.free < 1024_u64.pow(3) {
                    issues.push(format!(
                        "Low disk space for {}: {} free",
                        path.display(),
                        human_size(usage.free as f64)
                    ));
                }
            }
            _ => issues.push(format!("Destination not reachable: {}", path.display())),
        }
    }
    if input
        .gallery_dl_command
        .is_none_or(|command| command.is_empty())
    {
        issues.push("gallery-dl command is missing".to_owned());
    }
    if input.indices.len() > 1000 && input.workers > 10 {
        issues.push("Large queue with more than 10 workers may hit rate limits".to_owned());
    }
    issues
}

/// Confirmation text shown when preflight found issues (first 20 listed).
pub fn preflight_confirmation_text(issues: &[String]) -> String {
    let shown: Vec<&str> = issues.iter().take(20).map(String::as_str).collect();
    format!("Issues found:\n\n{}\n\nStart anyway?", shown.join("\n"))
}

/// Run the preflight audit. Without issues it logs `[audit] preflight
/// passed` and allows the start; with issues it asks through `confirm`
/// (the GUI question dialog) and returns the answer.
pub fn run_preflight_audit(
    input: &PreflightInput<'_>,
    confirm: &mut dyn FnMut(&str) -> bool,
    on_log: &mut dyn FnMut(&str),
) -> bool {
    let issues = preflight_audit_issues(input);
    if issues.is_empty() {
        on_log("[audit] preflight passed");
        return true;
    }
    confirm(&preflight_confirmation_text(&issues))
}

/// Official gallery-dl references block of the dependency helper
/// (`_official_gallery_dl_reference_text`, English source-run wording).
const OFFICIAL_REFERENCE_TEXT: &str = "Official references included in this helper:
- Official dependencies: https://github.com/mikf/gallery-dl#dependencies
- Configuration documentation: https://gdl-org.github.io/docs/configuration.html
- Default gallery-dl.conf example: https://github.com/mikf/gallery-dl/blob/master/docs/gallery-dl.conf

Official-content summary:
- gallery-dl uses a JSON-based configuration file.
- extractor.base-directory is the base folder for downloads. Official default: ./gallery-dl/.
- extractor.cookies may be a cookies.txt path, a cookie name-value object, or a browser-profile list such as [\"firefox\"].
- extractor.archive stores downloaded file IDs. The archive is an SQLite database and helps skip already-downloaded items.
- Windows config lookup includes %APPDATA%\\gallery-dl\\config.json, %USERPROFILE%\\gallery-dl\\config.json, and %USERPROFILE%\\gallery-dl.conf.
- Linux/macOS lookup includes /etc/gallery-dl.conf, $XDG_CONFIG_HOME/gallery-dl/config.json, ~/.config/gallery-dl/config.json, and ~/.gallery-dl.conf.";

/// Text of the dependency helper dialog (`_patched_show_dependency_helper`,
/// English, non-frozen wording like the other source-run texts).
pub fn dependency_helper_text(deps: &BTreeMap<String, bool>) -> String {
    let mut lines: Vec<String> = vec![
        "Dependency Helper - gallery-dl + GUI".to_owned(),
        "=".repeat(62),
        OFFICIAL_REFERENCE_TEXT.to_owned(),
        String::new(),
        "Detected status:".to_owned(),
    ];
    for (name, ok) in deps {
        lines.push(format!("- {name}: {}", if *ok { "OK" } else { "MISSING" }));
    }
    lines.push(String::new());
    lines.push("Application maintenance:".to_owned());
    if cfg!(windows) {
        lines.extend([
            "py -m pip install --upgrade pip setuptools wheel".to_owned(),
            "py -m pip install -U gallery-dl PySide6 openpyxl pillow keyring".to_owned(),
            "py -m pip install -U yt-dlp PySocks brotli zstandard PyYAML toml truststore jinja2"
                .to_owned(),
        ]);
    } else {
        lines.extend([
            "python3 -m pip install --upgrade pip setuptools wheel".to_owned(),
            "python3 -m pip install -U gallery-dl PySide6 openpyxl pillow keyring".to_owned(),
            "python3 -m pip install -U yt-dlp PySocks brotli zstandard PyYAML toml truststore jinja2".to_owned(),
        ]);
    }
    lines.extend([
        String::new(),
        "External tools:".to_owned(),
        "- Install FFmpeg if you need Pixiv Ugoira/media conversion.".to_owned(),
        "- Install mkvmerge for accurate Ugoira timecodes.".to_owned(),
        "- Install 7-Zip if you use 7z/xz archive output in the Feature Hub.".to_owned(),
        String::new(),
        "Notes:".to_owned(),
        "- This GUI still runs gallery-dl through subprocess; dependencies only affect gallery-dl capabilities.".to_owned(),
        "- openpyxl is only needed for XLSX import/export. Pillow is only needed for PNG\u{2192}WebP post-processing.".to_owned(),
        String::new(),
        "Active config checks:".to_owned(),
        "Choose a config in Config Maker, then use Preview \u{2192} Config helper.".to_owned(),
        "Link Builder helps with usernames, IDs and batches. Prepare safe test checks access before downloading media.".to_owned(),
    ]);
    lines.join("\n")
}

/// Help text explaining the gallery-dl download archive. The Python GUI
/// dialog that presented it is deferred to the GUI port.
pub const GALLERY_DL_ARCHIVE_HELP_TEXT: &str = r##"gallery-dl Archive Help

What gallery-dl already provides
- gallery-dl can use an archive database to remember downloaded media IDs.
- It is usually enabled through --download-archive FILE or through extractor.*.archive in config.
- When an ID is already in that archive, gallery-dl can skip it on the next run.
- The archive file is an SQLite database created and managed by gallery-dl.

What this GUI stores
- GUI sessions/autosave store the visible queue, settings, output field, cookies browser, worker count, and current input list.
- GUI sessions are not a replacement for gallery-dl's download archive.
- The GUI should not create another SQLite database for downloaded media because that duplicates gallery-dl's job and can confuse users.

Recommended setup
1) Use gallery-dl archive in your config or command when you want duplicate-download protection.
2) Use GUI Save Session when you want to reopen the same queue later.
3) Use Export Failed / Resume Unfinished for workflow recovery.

Command example
    gallery-dl --download-archive "D:\Rips\archive.sqlite3" "https://example.com/user/123"

Config example
{
  "extractor": {
    "archive": "~/gallery-dl/archive.sqlite3"
  }
}

Important
- Do not manually create a blank text file and rename it to .sqlite3.
- Let gallery-dl create the archive file automatically, or use a real SQLite tool only if you know what you are doing.
- Keep the archive path stable across projects if you want global duplicate protection.
"##;

/// The gallery-dl archive help text.
pub fn gallery_dl_archive_help_text() -> &'static str {
    GALLERY_DL_ARCHIVE_HELP_TEXT
}

/// JSON text of the archive config example (`extractor.archive` snippet).
pub fn archive_config_example_text() -> String {
    let config = serde_json::json!({
        "extractor": {
            "archive": "~/gallery-dl/archive.sqlite3"
        }
    });
    let mut text = serde_json::to_string_pretty(&config).unwrap_or_default();
    text.push('\n');
    text
}

/// Export the archive config example to `path`. App-data preparation
/// failures are redacted in the error message; write failures are reported
/// verbatim, matching the two Python `except` branches.
pub fn export_archive_config_example(
    path: &Path,
    prepare_app_data: &dyn Fn() -> io::Result<PathBuf>,
) -> Result<ReportMessage, ReportMessage> {
    if let Err(error) = prepare_app_data() {
        return Err(ReportMessage::error(
            "Archive config export failed",
            redact_sensitive_text(&error.to_string()),
        ));
    }
    match atomic_write_text(path, &archive_config_example_text()) {
        Ok(()) => Ok(ReportMessage::info(
            "Archive Config Example",
            format!(
                "Archive config example exported.\n\nThis is for gallery-dl's own archive feature, not a separate GUI database.\n\n{}",
                path.display()
            ),
        )),
        Err(error) => Err(ReportMessage::error(
            "Archive config export failed",
            error.to_string(),
        )),
    }
}

/// Outcome of opening the app-data folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenAppDataOutcome {
    Opened(PathBuf),
    CopiedToClipboard(PathBuf),
}

/// Warning shown when the folder could not be opened and its path was
/// copied to the clipboard instead.
pub fn app_data_open_warning_message(path: &Path) -> ReportMessage {
    ReportMessage::warning(
        "Open App Data Folder",
        format!(
            "Could not open the folder. Path copied to clipboard:\n{}",
            path.display()
        ),
    )
}

/// Prepare the app-data dir and open it with `opener` (in production
/// `gdl_core::open_path`, an argument-list spawn without a shell).
pub fn open_app_data_dir(
    prepare_app_data: &dyn Fn() -> io::Result<PathBuf>,
    opener: impl Fn(&Path) -> bool,
) -> Result<OpenAppDataOutcome, ReportMessage> {
    let app_dir = match prepare_app_data() {
        Ok(app_dir) => app_dir,
        Err(error) => {
            return Err(ReportMessage::error(
                "Open App Data Folder",
                redact_sensitive_text(&error.to_string()),
            ));
        }
    };
    if opener(&app_dir) {
        Ok(OpenAppDataOutcome::Opened(app_dir))
    } else {
        Ok(OpenAppDataOutcome::CopiedToClipboard(app_dir))
    }
}

fn copy_preserving(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = fs::metadata(source)?;
    let times = fs::FileTimes::new()
        .set_accessed(metadata.accessed()?)
        .set_modified(metadata.modified()?);
    // Copy through a writable handle, set the times, then apply the source
    // permissions: `fs::copy` would make a read-only source read-only first
    // and the timestamp update would fail with AccessDenied.
    let mut source_file = File::open(source)?;
    let mut destination_file = File::create_new(destination)?;
    let result = (|| {
        io::copy(&mut source_file, &mut destination_file)?;
        destination_file.set_times(times)?;
        destination_file.set_permissions(metadata.permissions())
    })();
    drop(destination_file);
    if result.is_err() {
        let _ = fs::remove_file(destination);
    }
    result
}

/// Success message for [`backup_config_file`].
pub fn backup_config_success_message(destination: &Path) -> ReportMessage {
    ReportMessage::info(
        "Backup Config",
        format!("Config backed up to:\n{}", destination.display()),
    )
}

/// Back up the active gallery-dl config into `backup_dir` under a unique
/// timestamped name (`.conf` when the source has no suffix), preserving
/// file metadata like `shutil.copy2`.
pub fn backup_config_file(
    config_path: Option<&str>,
    backup_dir: &Path,
    prepare_app_data: &dyn Fn() -> io::Result<PathBuf>,
) -> Result<PathBuf, ReportMessage> {
    let Some(config) = config_path.filter(|value| !value.is_empty()) else {
        return Err(ReportMessage::warning(
            "Backup Config",
            "No config path is selected/detected.",
        ));
    };
    let source = safe_expand_path(config);
    if !source.is_file() {
        return Err(ReportMessage::warning(
            "Backup Config",
            format!("Config is not a file:\n{}", source.display()),
        ));
    }
    let attempt = (|| -> io::Result<PathBuf> {
        prepare_app_data()?;
        fs::create_dir_all(backup_dir)?;
        let suffix = source.extension().map_or_else(
            || ".conf".to_owned(),
            |ext| format!(".{}", ext.to_string_lossy()),
        );
        let destination = backup_dir.join(format!(
            "config_backup_{}_{}{suffix}",
            timestamp_slug(),
            temp_suffix(),
        ));
        copy_preserving(&source, &destination)?;
        Ok(destination)
    })();
    attempt.map_err(|error| ReportMessage::error("Backup Config failed", error.to_string()))
}

/// A distinct archive name for each backup request, including concurrent
/// requests from separate application processes.
pub fn app_data_backup_target(backup_dir: &Path) -> PathBuf {
    backup_dir.join(format!(
        "app-data-backup-{}-{}.zip",
        timestamp_slug(),
        temp_suffix()
    ))
}

/// Guard for starting an app-data backup: downloads must finish first and
/// only one backup may run at a time.
pub fn backup_app_data_guard(
    active_workers: usize,
    already_running: bool,
) -> Option<ReportMessage> {
    if active_workers > 0 {
        return Some(ReportMessage::info(
            "Backup App Data",
            "Wait for the current download to finish before backing up app data.",
        ));
    }
    if already_running {
        return Some(ReportMessage::info(
            "Backup App Data",
            "A backup is already running.",
        ));
    }
    None
}

/// Success message shown when an app-data backup finishes.
pub fn backup_completed_message(path: &Path) -> ReportMessage {
    ReportMessage::info(
        "Backup App Data",
        format!("Backup created:\n{}", path.display()),
    )
}

/// Failure message shown when an app-data backup fails.
pub fn backup_failed_message(error: &str) -> ReportMessage {
    ReportMessage::error("Backup failed", error)
}

/// Start the app-data backup on a background thread.
pub fn start_app_data_backup_task(
    app_dir: PathBuf,
    backup_dir: PathBuf,
    target: PathBuf,
) -> CancellableFileTask<()> {
    CancellableFileTask::start(move |stop| {
        write_app_data_backup(&app_dir, &backup_dir, &target, Some(&stop))
            .map_err(FileTaskError::from)
    })
}

/// Guard for starting an output scan (one at a time, folder must exist).
pub fn scan_output_guard(folder: &Path, already_running: bool) -> Option<ReportMessage> {
    if already_running {
        return Some(ReportMessage::info(
            "Scan Output",
            "An output scan is already running.",
        ));
    }
    if !folder.is_dir() {
        return Some(ReportMessage::warning(
            "Scan Output",
            format!(
                "Folder does not exist or is not a directory:\n{}",
                folder.display()
            ),
        ));
    }
    None
}

/// Body text of the output-folder scanner dialog for one scan result.
pub fn format_scan_output_message(scan: &OutputScan) -> String {
    let mut message = format!(
        "Folder: {}\nFiles: {}\nDirectories: {}\nTotal size: {}",
        scan.folder.display(),
        scan.files,
        scan.dirs,
        human_size(scan.total as f64),
    );
    if scan.capped {
        message.push_str(&format!(
            "\n\nNote: scan stopped after {} entries. Totals are partial.",
            scan.scan_limit
        ));
    }
    if !scan.largest.is_empty() {
        let detail = scan
            .largest
            .iter()
            .map(|(size, path)| format!("{} - {}", human_size(*size as f64), path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        message.push_str(&format!("\n\nLargest files:\n{detail}"));
    }
    message
}

/// Success message shown when an output scan finishes.
pub fn scan_completed_message(scan: &OutputScan) -> ReportMessage {
    ReportMessage::info("Output Folder Scanner", format_scan_output_message(scan))
}

/// Failure message shown when an output scan fails.
pub fn scan_failed_message(error: &str) -> ReportMessage {
    ReportMessage::error("Scan failed", error)
}

/// Start the output-tree scan on a background thread.
pub fn start_scan_output_task(folder: PathBuf, scan_limit: u64) -> CancellableFileTask<OutputScan> {
    CancellableFileTask::start(move |stop| {
        scan_output_tree(&folder, scan_limit, Some(&stop)).map_err(FileTaskError::from)
    })
}

/// Exact dialog-string translations from `ReportsMixin._ui_translate_text`
/// (the `dialog_pairs` table). The shared `_translation_pairs` table lives
/// with the future GUI port and is supplied by the caller.
pub const DIALOG_TRANSLATION_PAIRS: &[(&str, &str)] = &[
    ("Command Builder", "Pembuat Command"),
    ("TXT Example", "Contoh TXT"),
    ("TXT example exported:", "Contoh TXT diekspor:"),
    ("TXT export failed", "Ekspor TXT gagal"),
    ("CSV Template", "Template CSV"),
    ("CSV template exported:", "Template CSV diekspor:"),
    ("CSV export failed", "Ekspor CSV gagal"),
    ("XLSX Template", "Template XLSX"),
    ("XLSX template exported:", "Template XLSX diekspor:"),
    ("XLSX export failed", "Ekspor XLSX gagal"),
    ("Template pack export failed", "Ekspor paket template gagal"),
    ("Quick Guide", "Panduan Singkat"),
    (
        "Quick guide copied to clipboard.",
        "Panduan singkat disalin ke clipboard.",
    ),
    ("Import", "Impor"),
    ("Import failed", "Impor gagal"),
    (
        "Stop the current download before importing a new database.",
        "Hentikan download yang sedang berjalan sebelum mengimpor database baru.",
    ),
    ("Paste", "Tempel"),
    (
        "Stop the current download before changing the input.",
        "Hentikan download yang sedang berjalan sebelum mengubah input.",
    ),
    ("Clipboard", "Clipboard"),
    ("Clipboard is empty.", "Clipboard kosong."),
    ("Clear", "Bersihkan"),
    (
        "Stop the current download before clearing the input.",
        "Hentikan download yang sedang berjalan sebelum membersihkan input.",
    ),
    ("Open destination", "Buka tujuan"),
    ("Destination is unknown.", "Tujuan belum diketahui."),
    ("Folder does not exist:", "Folder tidak ada:"),
    ("Move", "Pindah"),
    ("Select exactly one row.", "Pilih tepat satu baris."),
    ("Start", "Mulai"),
    (
        "A download is already running.",
        "Download sedang berjalan.",
    ),
    ("Delayed start", "Mulai tertunda"),
    (
        "A delayed start is already scheduled.",
        "Jadwal mulai tertunda sudah ada.",
    ),
    (
        "No URL or command loaded. Paste or import at least one row first.",
        "Belum ada URL atau command. Tempel atau impor minimal satu baris dulu.",
    ),
    ("gallery-dl missing", "gallery-dl belum ada"),
    (
        "gallery-dl was not found. Install gallery-dl first, then set the path in System > gallery-dl.",
        "gallery-dl tidak ditemukan. Install gallery-dl dulu, lalu atur path di Sistem > gallery-dl.",
    ),
    (
        "No enabled jobs to run.",
        "Tidak ada job aktif untuk dijalankan.",
    ),
    ("Queue", "Antrean"),
    (
        "Wait until the current run finishes before starting another run.",
        "Tunggu proses saat ini selesai sebelum memulai proses baru.",
    ),
    (
        "No valid jobs selected.",
        "Tidak ada job valid yang dipilih.",
    ),
    ("Retry", "Coba ulang"),
    (
        "No failed/stopped/cancelled jobs to retry.",
        "Tidak ada job gagal/dihentikan/dibatalkan untuk dicoba ulang.",
    ),
    (
        "Retry policy skipped all failed jobs. Open the main Queue tab > Retry Strategy to change it.",
        "Kebijakan retry melewati semua job gagal. Buka tab Antrean > Strategi Coba Ulang untuk mengubahnya.",
    ),
    (
        "Wait until the current run finishes before retrying selected rows.",
        "Tunggu proses saat ini selesai sebelum mencoba ulang baris terpilih.",
    ),
    ("Cancel", "Batal"),
    (
        "Select one or more queue rows first.",
        "Pilih satu atau beberapa baris antrean dulu.",
    ),
    (
        "Selected rows are already completed, stopped, or already cancelled.",
        "Baris terpilih sudah selesai, dihentikan, atau dibatalkan.",
    ),
    ("Config", "Config"),
    (
        "Stop the current download before changing the config file.",
        "Hentikan download yang sedang berjalan sebelum mengubah file config.",
    ),
    (
        "Config path is not detected.",
        "Path config belum terdeteksi.",
    ),
    ("Config JSON is valid.", "Config JSON valid."),
    ("Invalid config", "Config tidak valid"),
    (
        "Config exists. Non-JSON config was not parsed.",
        "Config ada. Config non-JSON tidak diparse.",
    ),
    ("Create config failed", "Gagal membuat config"),
    ("Open config failed", "Gagal membuka config"),
    ("Output directory", "Folder output"),
    (
        "Stop the current download before changing the output directory.",
        "Hentikan download yang sedang berjalan sebelum mengubah folder output.",
    ),
    ("Command Preview", "Pratinjau Command"),
    ("Check gallery-dl version", "Cek versi gallery-dl"),
    (
        "Version check is already running.",
        "Pengecekan versi sedang berjalan.",
    ),
    (
        "Check gallery-dl version failed",
        "Cek versi gallery-dl gagal",
    ),
    ("Save session failed", "Simpan sesi gagal"),
    ("Load session", "Muat sesi"),
    (
        "Stop the current download before loading a session.",
        "Hentikan download yang sedang berjalan sebelum memuat sesi.",
    ),
    ("Load session failed", "Muat sesi gagal"),
    (
        "Session file cannot be loaded:",
        "File sesi tidak bisa dimuat:",
    ),
    ("Export failed", "Ekspor gagal"),
    (
        "No failed/stopped/cancelled jobs.",
        "Tidak ada job gagal/dihentikan/dibatalkan.",
    ),
    ("Error report", "Laporan error"),
    ("No results yet.", "Belum ada hasil."),
    ("No errors to report.", "Tidak ada error untuk dilaporkan."),
    ("Export Error CSV", "Ekspor CSV Error"),
    ("Audit Mode", "Mode Audit"),
    ("Archive config export failed", "Ekspor config arsip gagal"),
    ("Backup Config", "Backup Config"),
    (
        "No config path is selected/detected.",
        "Path config belum dipilih/terdeteksi.",
    ),
    ("Config does not exist:", "Config tidak ada:"),
    ("Config backed up to:", "Config dibackup ke:"),
    ("Backup Config failed", "Backup Config gagal"),
    ("Backup App Data", "Backup Data App"),
    ("Backup created:", "Backup dibuat:"),
    ("Backup failed", "Backup gagal"),
    ("Scan Output", "Pindai Output"),
    ("Scan failed", "Pindai gagal"),
    ("Save TXT failed", "Simpan TXT gagal"),
    ("TXT saved:", "TXT disimpan:"),
    ("Save CSV failed", "Simpan CSV gagal"),
    ("CSV saved:", "CSV disimpan:"),
    ("Save XLSX failed", "Simpan XLSX gagal"),
    ("XLSX saved:", "XLSX disimpan:"),
    (
        "openpyxl is required for XLSX export.\n\nInstall with:\npip install openpyxl",
        "openpyxl diperlukan untuk ekspor XLSX.\n\nInstall dengan:\npip install openpyxl",
    ),
    ("Command copied.", "Command disalin."),
    ("Guide copied.", "Panduan disalin."),
    ("URL is required.", "URL wajib diisi."),
    ("Save Policy", "Simpan Kebijakan"),
    ("Save", "Simpan"),
    ("Health Check", "Cek Kesehatan"),
    (
        "gallery-dl command not found",
        "command gallery-dl tidak ditemukan",
    ),
    ("config file does not exist yet", "file config belum dibuat"),
    (
        "config exists but JSON is invalid",
        "config ada tetapi JSON tidak valid",
    ),
    ("config path is not a file", "path config bukan file"),
    ("output dir problem", "masalah folder output"),
    ("loaded jobs", "job dimuat"),
    ("SSL certificate bypass", "Bypass sertifikat SSL"),
    ("HypnoHub cautious mode", "Mode hati-hati HypnoHub"),
    ("Rule34 cautious mode", "Mode hati-hati Rule34"),
    ("Booru tag batch", "Batch tag booru"),
    ("Resume large batch", "Lanjutkan batch besar"),
    ("Select adult booru", "Pilih booru dewasa"),
    (
        "No certificate check / skip SSL cert",
        "Tanpa cek sertifikat / skip SSL",
    ),
    (
        "No skip / overwrite existing",
        "Tanpa skip / timpa file lama",
    ),
    ("Ignore default config", "Abaikan config default"),
    ("Use .netrc auth", "Pakai auth .netrc"),
    ("Sleep skip", "Jeda saat skip"),
    ("Sleep extractor", "Jeda extractor"),
    ("Sleep retries", "Jeda retry"),
    ("Chunk size", "Ukuran chunk"),
    ("Abort after skip", "Abort setelah skip"),
    ("Terminate after skip", "Terminate setelah skip"),
    ("Cookies export", "Ekspor cookies"),
    ("Close", "Tutup"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::parse_text_database;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-reports-{name}-{}-{}",
            std::process::id(),
            temp_suffix()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn collect_messages() -> (Vec<String>, Vec<ReportMessage>) {
        (Vec::new(), Vec::new())
    }

    #[cfg(windows)]
    #[test]
    fn backup_relative_paths_compare_case_insensitively() {
        let base = Path::new(r"C:\Users\X\AppData\Roaming\GdlScrape");
        let child = Path::new(r"c:\users\x\appdata\roaming\gdlscrape\Backups\old.zip");
        assert_eq!(
            relative_under(child, base).expect("case-insensitive prefix"),
            Path::new(r"Backups\old.zip")
        );
        assert!(path_eq_ci(
            Path::new(r"Backups\Old.ZIP"),
            Path::new(r"backups\old.zip")
        ));
        assert!(!path_eq_ci(Path::new("Backups"), Path::new("Backups2")));
    }

    #[test]
    fn file_task_redacts_failure_text() {
        let stop = AtomicBool::new(false);
        let outcome = run_file_task(
            |_stop| -> Result<(), FileTaskError> {
                Err(FileTaskError::failed("--password background-task-secret"))
            },
            &stop,
        );
        let Some(FileTaskOutcome::Failed(message)) = outcome else {
            panic!("expected failed outcome");
        };
        assert!(!message.contains("background-task-secret"));
        assert!(message.contains("***REDACTED***"));
    }

    #[cfg(unix)]
    #[test]
    fn report_temporary_files_and_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("private-temp");
        let (file, file_path) = create_temp_file(&root, "backup.zip").expect("private file");
        drop(file);
        let directory = create_unique_dir(&root, ".snapshot-").expect("private directory");
        assert_eq!(
            fs::metadata(file_path)
                .expect("file mode")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&directory)
                .expect("directory mode")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn file_task_suppresses_completed_and_interrupted_when_stopped() {
        let stop = AtomicBool::new(true);
        assert_eq!(
            run_file_task(|_stop| Ok::<(), FileTaskError>(()), &stop),
            None
        );
        let stop = AtomicBool::new(false);
        assert_eq!(
            run_file_task(
                |_stop| Err::<(), FileTaskError>(FileTaskError::Interrupted),
                &stop
            ),
            None
        );
        assert_eq!(
            run_file_task(|_stop| Ok::<u32, FileTaskError>(7), &stop),
            Some(FileTaskOutcome::Completed(7))
        );
    }

    #[test]
    fn file_task_thread_delivers_outcome_and_stop_flag() {
        let mut task = CancellableFileTask::start(|_stop| Ok::<u32, FileTaskError>(42));
        assert_eq!(task.wait_outcome(), Some(FileTaskOutcome::Completed(42)));
        let task = CancellableFileTask::start(|_stop| Ok::<u32, FileTaskError>(1));
        task.stop();
        assert!(task.is_stopped());
    }

    #[test]
    fn compact_and_scroll_messages_redact_secrets() {
        let prepared = prepare_compact_message(
            "Failure",
            "Command --password dialog-boundary-secret failed",
            "error",
            false,
            &[],
        );
        assert!(!prepared.message.contains("dialog-boundary-secret"));
        assert!(prepared.message.contains("***REDACTED***"));
        assert_eq!(prepared.icon_level(), "error");

        let long = format!(
            "Command --password scroll-boundary-secret failed\n{}",
            "x".repeat(800)
        );
        let (prepared, presentation) =
            prepare_scroll_message("Failure", &long, "error", false, &[]);
        assert!(!prepared.message.contains("scroll-boundary-secret"));
        assert_eq!(presentation, MessagePresentation::Scroll);

        let (prepared, presentation) =
            prepare_scroll_message("Failure", "short", "info", false, &[]);
        assert_eq!(prepared.message, "short");
        assert_eq!(presentation, MessagePresentation::Compact);
        assert_eq!(message_icon_level("bogus"), "info");
    }

    #[test]
    fn ui_translate_handles_exact_prefix_and_disabled() {
        assert_eq!(
            ui_translate_text("Export failed", false, &[]),
            "Export failed"
        );
        assert_eq!(
            ui_translate_text("Export failed", true, &[]),
            "Ekspor gagal"
        );
        assert_eq!(
            ui_translate_text("Backup Config failed", true, &[]),
            "Backup Config gagal"
        );
        assert_eq!(
            ui_translate_text("Audit Mode: ON", true, &[]),
            "Mode Audit: ON"
        );
        assert_eq!(
            ui_translate_text("Config backed up to:\nD:/x", true, &[]),
            "Config dibackup ke:\nD:/x"
        );
        // Caller-supplied pairs join the merged map, dialog pairs win ties.
        let pairs = [("Export failed", "Caller Wins"), ("Custom", "Khusus")];
        assert_eq!(ui_translate_text("Custom", true, &pairs), "Khusus");
        // Longest prefix wins.
        let pairs = [("Mode", "M"), ("Mode Audit", "MA")];
        assert_eq!(ui_translate_text("Mode Audit: x", true, &pairs), "MA: x");
    }

    #[test]
    fn restorable_autosave_needs_schema_or_commands_object() {
        assert!(is_restorable_autosave(&serde_json::json!({"schema": 4})));
        assert!(is_restorable_autosave(&serde_json::json!({"commands": ""})));
        assert!(!is_restorable_autosave(&serde_json::json!({"other": 1})));
        assert!(!is_restorable_autosave(&serde_json::json!(["schema"])));
        assert!(!is_restorable_autosave(&serde_json::json!("schema")));
    }

    #[test]
    fn autosave_directory_is_not_moved_and_is_logged() {
        let dir = temp_root("autosave-dir");
        let autosave = dir.join("autosave_session.json");
        fs::create_dir_all(&autosave).expect("mkdir autosave");
        let marker = autosave.join("keep.txt");
        fs::write(&marker, "keep").expect("marker");
        let mut logs: Vec<String> = Vec::new();
        let mut applied = false;
        let outcome = load_autosave_silently(
            &autosave,
            &mut |_data| {
                applied = true;
                Ok(())
            },
            &mut |line| logs.push(line.to_owned()),
        );
        assert_eq!(outcome, AutosaveOutcome::IgnoredNotFile);
        assert!(marker.is_file());
        assert!(!applied);
        assert!(logs[0].contains("not a file"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn autosave_read_failure_keeps_file_and_invalid_json_quarantines() {
        let dir = temp_root("autosave-quarantine");
        // Binary content makes read_text_safely fail: file must be kept.
        let autosave = dir.join("autosave_session.json");
        let mut bytes = vec![0_u8; 64];
        bytes[10] = 1;
        fs::write(&autosave, &bytes).expect("write binary");
        let mut logs: Vec<String> = Vec::new();
        let outcome = load_autosave_silently(&autosave, &mut |_data| Ok(()), &mut |line| {
            logs.push(line.to_owned())
        });
        assert_eq!(outcome, AutosaveOutcome::ReadFailed);
        assert!(autosave.is_file());
        assert!(logs[0].contains("read failed (file kept intact)"));

        fs::write(&autosave, "{invalid json").expect("write invalid");
        let outcome = load_autosave_silently(&autosave, &mut |_data| Ok(()), &mut |line| {
            logs.push(line.to_owned())
        });
        assert!(matches!(outcome, AutosaveOutcome::Quarantined { .. }));
        assert!(!autosave.exists());
        let quarantined: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bad_"))
            .collect();
        assert_eq!(quarantined.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn autosave_restore_failure_keeps_file_without_quarantine() {
        let dir = temp_root("autosave-apply-fail");
        let autosave = dir.join("autosave_session.json");
        fs::write(
            &autosave,
            r#"{"schema": 4, "commands": "https://example.com/a"}"#,
        )
        .expect("write autosave");
        let mut logs: Vec<String> = Vec::new();
        let outcome = load_autosave_silently(
            &autosave,
            &mut |_data| Err("bad field".to_owned()),
            &mut |line| logs.push(line.to_owned()),
        );
        assert_eq!(outcome, AutosaveOutcome::RestoreFailed);
        assert!(autosave.is_file());
        assert!(logs[0].contains("restore failed (file kept intact): bad field"));
        let outcome = load_autosave_silently(&autosave, &mut |_data| Ok(()), &mut |line| {
            logs.push(line.to_owned())
        });
        assert_eq!(outcome, AutosaveOutcome::Restored);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn safe_write_file_logs_success_and_reports_failure() {
        let dir = temp_root("safe-write");
        let (mut logs, mut messages) = collect_messages();
        let target = dir.join("nested/out.txt");
        assert!(safe_write_file(
            &target,
            "payload",
            "Export TXT",
            &mut |line| logs.push(line.to_owned()),
            &mut |message| messages.push(message.clone()),
        ));
        assert_eq!(fs::read_to_string(&target).expect("read"), "payload");
        assert_eq!(logs, [format!("[export] saved: {}", target.display())]);

        let blocker = dir.join("blocker");
        fs::write(&blocker, "file").expect("blocker");
        let bad_target = blocker.join("out.txt");
        assert!(!safe_write_file(
            &bad_target,
            "payload",
            "Export TXT",
            &mut |line| logs.push(line.to_owned()),
            &mut |message| messages.push(message.clone()),
        ));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].title, "Export TXT failed");
        assert!(messages[0].message.contains("Could not write file:"));
        assert_eq!(messages[0].level, "error");
        let _ = fs::remove_dir_all(dir);
    }

    fn job_with_url(raw: &str, url: &str) -> DownloadJob {
        DownloadJob::new(raw, raw.contains("gallery-dl"), url)
    }

    #[test]
    fn text_exports_redact_inline_credentials() {
        let source = "gallery-dl --password export-secret https://example.com/a?token=url-secret";
        let jobs = vec![gdl_core::parse_line(source, "", "").expect("parse job")];
        let failed = BTreeSet::from([0]);
        let empty = BTreeSet::new();
        let exported = export_failed_text(&jobs, &failed, &empty, &empty).expect("export text");
        for secret in ["export-secret", "url-secret"] {
            assert!(!exported.contains(secret));
        }
        assert!(exported.contains("***REDACTED***"));
        assert!(exported.contains("https://example.com/a"));

        let exported_txt = export_txt_text(&format!("# Project\n{source}"));
        assert!(exported_txt.starts_with("# Project\n"));
        assert!(!exported_txt.contains("export-secret"));

        let exported_logs = export_logs_text(&[
            "gallery-dl --password log-export-secret https://example.com/a".to_owned(),
        ]);
        assert!(!exported_logs.contains("log-export-secret"));
        assert!(exported_logs.contains("***REDACTED***"));
        assert!(export_failed_text(&jobs, &empty, &empty, &empty).is_none());
    }

    #[test]
    fn export_failed_preserves_job_tags_notes_and_resets() {
        let jobs = parse_text_database(
            "# Project\n#@notes First note\nhttps://example.com/a\n#\nhttps://example.com/b",
        )
        .expect("parse jobs");
        let failed = BTreeSet::from([0, 1]);
        let empty = BTreeSet::new();
        let exported = export_failed_text(&jobs, &failed, &empty, &empty).expect("export");
        let recovered = parse_text_database(&exported).expect("reparse");
        assert_eq!(
            recovered
                .iter()
                .map(|job| (job.url.clone(), job.tag.clone(), job.notes.clone()))
                .collect::<Vec<_>>(),
            jobs.iter()
                .map(|job| (job.url.clone(), job.tag.clone(), job.notes.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn error_report_skips_done_and_stale_and_redacts() {
        let mut jobs = vec![job_with_url(
            "https://example.com/a",
            "https://example.com/a",
        )];
        jobs[0].service = "example".to_owned();
        let mut results = BTreeMap::new();
        let mut done = JobResult::new(0, "done");
        done.message = "ok".to_owned();
        results.insert(0, done);
        assert_eq!(
            error_report_html(&jobs, &results),
            ErrorReportOutcome::NoErrors
        );
        assert_eq!(
            error_report_html(&jobs, &BTreeMap::new()),
            ErrorReportOutcome::NoResults
        );

        let mut failed = JobResult::new(0, "failed");
        failed.message = "HTTP 404 --password report-secret".to_owned();
        let mut results = BTreeMap::new();
        results.insert(0, failed);
        results.insert(9, JobResult::new(9, "failed"));
        let ErrorReportOutcome::Html(doc) = error_report_html(&jobs, &results) else {
            panic!("expected html report");
        };
        assert!(doc.contains("not-found"));
        assert!(!doc.contains("report-secret"));
        assert!(doc.contains("***REDACTED***"));
    }

    #[test]
    fn log_analyzer_ignores_paths_and_counts_categories() {
        let lines = vec![
            r"[W1] C:\Downloads\error-photo.jpg".to_owned(),
            "[W2] /downloads/warning.png".to_owned(),
            r"[input] imported: C:\warning-links.csv".to_owned(),
            "[W1] [gallery-dl][error] HTTP request failed: 404".to_owned(),
            "[W2] [gallery-dl][warning] retrying request".to_owned(),
        ];
        let counts = analyze_log_lines(&lines);
        assert_eq!(counts.errors, 1);
        assert_eq!(counts.warnings, 1);
        assert_eq!(counts.not_found, 1);
        assert_eq!(
            log_analyzer_text(&counts),
            "network: 0\nauth/cookies: 0\nnot-found: 1\nconfig: 0\npath: 0\nrate-limit: 0\nunknown: 0\nwarnings: 1\nerrors: 1"
        );
        let emoji = analyze_log_lines(&["⚠ something ❌ failed".to_owned()]);
        assert_eq!((emoji.warnings, emoji.errors), (1, 1));
    }

    fn diagnostic_input<'a>(
        output: &'a str,
        command: Option<&'a str>,
        logs: &'a [String],
    ) -> DiagnosticInput<'a> {
        DiagnosticInput {
            output_text: output,
            config_path: None,
            gallery_dl_command: command,
            jobs: 0,
            done: 0,
            failed: 0,
            stopped: 0,
            cancelled: 0,
            workers: 3,
            cookies_browser: "none",
            retries: 0,
            audit_mode: false,
            compact_mode: false,
            log_lines: logs,
        }
    }

    #[test]
    fn diagnostic_data_does_not_create_missing_output_directory() {
        let dir = temp_root("diagnostic-missing");
        let output = dir.join("missing").join("downloads");
        let output_text = output.display().to_string();
        let data = diagnostic_data_with(
            &diagnostic_input(&output_text, Some("gallery-dl"), &[]),
            BTreeMap::new(),
            "2026-01-01 00:00:00".to_owned(),
            "test-platform".to_owned(),
            "test-runtime".to_owned(),
        );
        assert!(!output.exists());
        match &data.output {
            DiskProbe::Ok {
                exists,
                capacity_checked_at,
                ..
            } => {
                assert!(!exists);
                assert_eq!(Path::new(capacity_checked_at), dir.as_path());
            }
            DiskProbe::Failed { error, .. } => panic!("unexpected probe failure: {error}"),
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostic_data_redacts_gallery_dl_command() {
        let data = diagnostic_data_with(
            &diagnostic_input(
                ".",
                Some("python -m gallery_dl --password audit-secret"),
                &[],
            ),
            BTreeMap::new(),
            "2026-01-01 00:00:00".to_owned(),
            "test-platform".to_owned(),
            "test-runtime".to_owned(),
        );
        assert!(!data.gallery_dl_command.contains("audit-secret"));
        assert!(data.gallery_dl_command.contains("***REDACTED***"));
        assert_eq!(
            diagnostic_data_with(
                &diagnostic_input(".", None, &[]),
                BTreeMap::new(),
                String::new(),
                String::new(),
                String::new(),
            )
            .gallery_dl_command,
            "not found"
        );
    }

    #[test]
    fn diagnostic_html_renders_sections_and_escapes() {
        let mut deps = BTreeMap::new();
        deps.insert("present".to_owned(), true);
        deps.insert("absent".to_owned(), false);
        let data = diagnostic_data_with(
            &diagnostic_input(".", Some("gallery-dl"), &[]),
            deps,
            "2026-01-01 00:00:00".to_owned(),
            "test-platform".to_owned(),
            "test-runtime".to_owned(),
        );
        let mut job = job_with_url("https://example.com/a", "https://example.com/a");
        job.service = "example".to_owned();
        job.ident = "a".to_owned();
        let mut result = JobResult::new(0, "failed");
        result.message = "<script>alert(1)</script>".to_owned();
        let html = diagnostic_html(&data, &[job], &BTreeMap::from([(0, result)]));
        assert!(html.starts_with("<!doctype html>\n<html><head>"));
        assert!(html.contains("<title>GdlScrape Audit Report</title>"));
        assert!(html.contains("<td>present</td><td>OK</td>"));
        assert!(html.contains("<td>absent</td><td>MISSING</td>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
        assert!(html.contains("'ok': True") || html.contains("ok&#x27;: True"));
    }

    #[test]
    fn audit_report_generation_failure_writes_nothing() {
        let dir = temp_root("audit-fail");
        let target = dir.join("audit.html");
        let (mut logs, mut messages) = collect_messages();
        let ok = export_audit_report(
            &target,
            || Err("diagnostics unavailable".to_owned()),
            &|| Ok(dir.clone()),
            &mut |line| logs.push(line.to_owned()),
            &mut |message| messages.push(message.clone()),
        );
        assert!(!ok);
        assert!(!target.exists());
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].title, "Export audit HTML failed");

        let ok = export_audit_report(
            &target,
            || Err("unused".to_owned()),
            &|| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "storage unavailable",
                ))
            },
            &mut |line| logs.push(line.to_owned()),
            &mut |message| messages.push(message.clone()),
        );
        assert!(!ok);
        assert!(!target.exists());
        assert_eq!(messages.len(), 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn error_summary_csv_sanitizes_redacts_and_skips_done() {
        let mut job = job_with_url(
            "https://example.com/a",
            "https://example.com/a?token=url-secret",
        );
        job.service = "=cmd".to_owned();
        job.ident = "42".to_owned();
        let mut result = JobResult::new(0, "failed");
        result.rc = Some(7);
        result.message = "failed --password csv-secret".to_owned();
        let mut results = BTreeMap::new();
        results.insert(0, result);
        results.insert(3, JobResult::new(3, "done"));
        let text = error_summary_csv_text(&[job], &results);
        assert!(text.contains("\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
        let mut rows = csv::Reader::from_reader(text.as_bytes());
        let records: Vec<_> = rows.records().collect();
        assert_eq!(records.len(), 1);
        let record = records[0].as_ref().expect("record");
        assert_eq!(&record[0], "1");
        assert_eq!(&record[3], "'=cmd");
        assert_eq!(&record[6], "7");
        assert!(!record[5].contains("url-secret"));
        assert!(!record[7].contains("csv-secret"));
        assert!(record[7].contains("***REDACTED***"));
    }

    #[test]
    fn toggle_audit_mode_texts_match_python() {
        let (enabled, message, log_line) = toggle_audit_mode(false, false);
        assert!(enabled);
        assert_eq!(message.message, "Audit Mode: ON");
        assert_eq!(log_line, "[audit] audit mode enabled");
        let (enabled, message, log_line) = toggle_audit_mode(true, false);
        assert!(!enabled);
        assert_eq!(message.message, "Audit Mode: OFF");
        assert_eq!(log_line, "[audit] audit mode disabled");
        let (_enabled, message, _log) = toggle_audit_mode(false, true);
        assert_eq!(message.message, "Audit Mode: AKTIF");
        let (_enabled, message, _log) = toggle_audit_mode(true, true);
        assert_eq!(message.message, "Audit Mode: MATI");
    }

    #[test]
    fn preflight_rejects_file_destination_and_passes_clean_tree() {
        let dir = temp_root("preflight");
        let destination = dir.join("not-a-folder");
        fs::write(&destination, "occupied").expect("write destination file");
        let jobs = vec![{
            let mut job = job_with_url("url", "https://example.com");
            job.dest = destination.display().to_string();
            job
        }];
        let indices = [0_usize];
        let output = dir.display().to_string();
        let input = PreflightInput {
            output_text: &output,
            jobs: &jobs,
            indices: &indices,
            gallery_dl_command: Some("gallery-dl"),
            workers: 3,
        };
        let issues = preflight_audit_issues(&input);
        assert!(issues.iter().any(|issue| issue.contains("not a directory")));

        let mut asked: Vec<String> = Vec::new();
        let mut logs: Vec<String> = Vec::new();
        let allowed = run_preflight_audit(
            &input,
            &mut |text| {
                asked.push(text.to_owned());
                false
            },
            &mut |line| logs.push(line.to_owned()),
        );
        assert!(!allowed);
        assert!(asked[0].contains("not a directory"));
        assert!(asked[0].starts_with("Issues found:\n\n"));

        let clean_jobs: Vec<DownloadJob> = Vec::new();
        let clean_indices: [usize; 0] = [];
        let clean = PreflightInput {
            output_text: &output,
            jobs: &clean_jobs,
            indices: &clean_indices,
            gallery_dl_command: Some("gallery-dl"),
            workers: 3,
        };
        assert!(run_preflight_audit(
            &clean,
            &mut |_text| panic!("must not ask on clean preflight"),
            &mut |line| logs.push(line.to_owned()),
        ));
        assert_eq!(
            logs.last().map(String::as_str),
            Some("[audit] preflight passed")
        );

        let missing_command = PreflightInput {
            gallery_dl_command: None,
            ..clean.clone()
        };
        assert!(
            preflight_audit_issues(&missing_command)
                .iter()
                .any(|issue| issue == "gallery-dl command is missing")
        );

        let many: Vec<usize> = (0..1001).collect();
        let crowded = PreflightInput {
            indices: &many,
            workers: 11,
            ..clean
        };
        assert!(
            preflight_audit_issues(&crowded)
                .iter()
                .any(|issue| issue.contains("more than 10 workers"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dependency_helper_lists_statuses_and_install_commands() {
        let mut deps = BTreeMap::new();
        deps.insert("gallery-dl".to_owned(), true);
        deps.insert("openpyxl".to_owned(), false);
        let text = dependency_helper_text(&deps);
        assert!(text.starts_with("Dependency Helper - gallery-dl + GUI\n"));
        assert!(text.contains("Official references included in this helper:"));
        assert!(text.contains("Detected status:\n- gallery-dl: OK\n- openpyxl: MISSING\n"));
        assert!(text.contains("Application maintenance:"));
        assert!(text.contains("pip install -U gallery-dl PySide6 openpyxl pillow keyring"));
        assert!(text.ends_with("Prepare safe test checks access before downloading media."));
    }

    #[test]
    fn archive_help_and_config_example_texts_match_python() {
        let help = gallery_dl_archive_help_text();
        assert!(help.starts_with("gallery-dl Archive Help\n\nWhat gallery-dl already provides\n"));
        assert!(help.contains("gallery-dl --download-archive \"D:\\Rips\\archive.sqlite3\""));
        assert!(help.ends_with("global duplicate protection.\n"));
        assert_eq!(
            archive_config_example_text(),
            "{\n  \"extractor\": {\n    \"archive\": \"~/gallery-dl/archive.sqlite3\"\n  }\n}\n"
        );
    }

    #[test]
    fn archive_example_and_app_data_failures_are_reported() {
        let dir = temp_root("archive-failures");
        let target = dir.join("example.json");
        let failure = export_archive_config_example(&target, &|| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "storage unavailable --password prep-secret",
            ))
        })
        .expect_err("prepare failure");
        assert_eq!(failure.title, "Archive config export failed");
        assert!(!failure.message.contains("prep-secret"));

        let ok =
            export_archive_config_example(&target, &|| Ok(dir.clone())).expect("write example");
        assert_eq!(ok.title, "Archive Config Example");
        assert!(ok.message.contains("not a separate GUI database."));
        assert!(
            fs::read_to_string(&target)
                .expect("read example")
                .ends_with('\n')
        );

        let failure = open_app_data_dir(
            &|| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "storage unavailable",
                ))
            },
            |_path| true,
        )
        .expect_err("open preparation failure");
        assert_eq!(failure.title, "Open App Data Folder");
        let outcome = open_app_data_dir(&|| Ok(dir.clone()), |_path| true).expect("open succeeds");
        assert_eq!(outcome, OpenAppDataOutcome::Opened(dir.clone()));
        let outcome =
            open_app_data_dir(&|| Ok(dir.clone()), |_path| false).expect("clipboard fallback");
        assert_eq!(outcome, OpenAppDataOutcome::CopiedToClipboard(dir.clone()));
        assert!(
            app_data_open_warning_message(&dir)
                .message
                .contains("Path copied to clipboard:")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_config_file_copies_and_reports_states() {
        let dir = temp_root("backup-config");
        let backup_dir = dir.join("backups");
        assert_eq!(
            backup_config_file(None, &backup_dir, &|| Ok(dir.clone()))
                .expect_err("no config path")
                .message,
            "No config path is selected/detected."
        );

        let missing = dir.join("missing.json");
        let failure =
            backup_config_file(Some(&missing.display().to_string()), &backup_dir, &|| {
                Ok(dir.clone())
            })
            .expect_err("config not a file");
        assert!(failure.message.contains("Config is not a file:"));

        let source = dir.join("config.json");
        fs::write(&source, "{}").expect("write config");
        let destination =
            backup_config_file(Some(&source.display().to_string()), &backup_dir, &|| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "fixture denied",
                ))
            })
            .expect_err("prepare failure");
        assert_eq!(destination.title, "Backup Config failed");
        assert!(destination.message.contains("fixture denied"));

        let destination =
            backup_config_file(Some(&source.display().to_string()), &backup_dir, &|| {
                Ok(dir.clone())
            })
            .expect("copy config");
        assert_eq!(fs::read_to_string(&destination).expect("read copy"), "{}");
        assert!(
            destination
                .file_name()
                .expect("file name")
                .to_string_lossy()
                .starts_with("config_backup_")
        );
        assert!(
            destination
                .extension()
                .map(|ext| ext == "json")
                .unwrap_or(false)
        );
        assert!(
            backup_config_success_message(&destination)
                .message
                .contains("Config backed up to:")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_requests_keep_separate_files_and_never_replace_an_existing_config_copy() {
        let dir = temp_root("separate-backups");
        let source = dir.join("source.json");
        fs::write(&source, "{\"version\":1}").expect("first config");
        let backup_dir = dir.join("backups");
        let first = backup_config_file(Some(&source.to_string_lossy()), &backup_dir, &|| {
            Ok(dir.clone())
        })
        .expect("first backup");
        fs::write(&source, "{\"version\":2}").expect("second config");
        let second = backup_config_file(Some(&source.to_string_lossy()), &backup_dir, &|| {
            Ok(dir.clone())
        })
        .expect("second backup");
        assert_ne!(first, second);
        assert_eq!(first.extension(), second.extension());
        let error = copy_preserving(&source, &first).expect_err("existing destination");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read_to_string(first).expect("older backup"),
            "{\"version\":1}"
        );
        assert_eq!(
            fs::read_to_string(second).expect("newer backup"),
            "{\"version\":2}"
        );
        assert_ne!(
            app_data_backup_target(&backup_dir),
            app_data_backup_target(&backup_dir)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn scan_keeps_only_ten_largest_and_respects_limit() {
        let dir = temp_root("scan-largest");
        for index in 0..15_u64 {
            fs::write(
                dir.join(format!("file-{index}.bin")),
                vec![b'x'; index as usize],
            )
            .expect("write fixture");
        }
        let scan = scan_output_tree_default(&dir).expect("scan");
        assert_eq!(scan.files, 15);
        assert_eq!(scan.largest.len(), 10);
        assert_eq!(scan.largest[0].0, 14);
        assert!(!scan.capped);

        let capped = scan_output_tree(&dir, 5, None).expect("capped scan");
        assert!(capped.capped);
        assert_eq!(capped.scanned, 5);
        assert!(
            format_scan_output_message(&capped)
                .contains("scan stopped after 5 entries. Totals are partial.")
        );
        assert!(
            scan_completed_message(&scan)
                .message
                .contains("Largest files:")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn scan_cancelled_and_precancelled_backup_fail_without_touching_source() {
        let dir = temp_root("cancelled");
        let stop = AtomicBool::new(true);
        let error = scan_output_tree(&dir, 10, Some(&stop)).expect_err("cancelled scan");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), "scan cancelled");

        // A missing source plus a preset stop flag must still report the
        // cancellation: the walk never reaches the filesystem.
        let missing = dir.join("missing-source");
        let target = dir.join("backup.zip");
        let error = write_app_data_backup(&missing, &dir.join("backups"), &target, Some(&stop))
            .expect_err("cancelled backup");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), "backup cancelled");
        assert!(!target.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn scan_guards_report_messages() {
        let dir = temp_root("scan-guards");
        assert!(
            scan_output_guard(&dir, true).is_some_and(|m| m.message.contains("already running"))
        );
        let missing = dir.join("missing");
        let warning = scan_output_guard(&missing, false).expect("warning");
        assert_eq!(warning.level, "warning");
        assert!(
            warning
                .message
                .contains("Folder does not exist or is not a directory:")
        );
        assert!(scan_output_guard(&dir, false).is_none());
        assert!(backup_app_data_guard(1, false).is_some_and(|m| m.message.contains("Wait for")));
        assert!(
            backup_app_data_guard(0, true).is_some_and(|m| m.message.contains("already running"))
        );
        assert!(backup_app_data_guard(0, false).is_none());
        assert_eq!(
            backup_completed_message(Path::new("b.zip")).message,
            "Backup created:\nb.zip"
        );
        assert_eq!(scan_failed_message("boom").title, "Scan failed");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn output_scan_rejects_linked_root_and_skips_junction_contents() {
        let dir = temp_root("scan-linked");
        #[cfg(windows)]
        {
            use std::process::Command;
            let outside = temp_root("scan-linked-outside");
            fs::write(outside.join("private.txt"), "outside fixture").expect("outside file");
            let link = dir.join("linked");
            let status = Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("mklink");
            if status.success() {
                let error = scan_output_tree_default(&link).expect_err("linked root");
                assert!(error.to_string().contains("linked"), "{error}");
                fs::write(dir.join("own.txt"), "own").expect("own file");
                let scan = scan_output_tree_default(&dir).expect("scan with junction");
                assert_eq!((scan.files, scan.total), (1, 3));
            }
            let _ = fs::remove_dir_all(outside);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = temp_root("scan-linked-outside");
            fs::write(outside.join("private.txt"), "outside fixture").expect("outside file");
            let link = dir.join("linked");
            symlink(&outside, &link).expect("symlink");
            let error = scan_output_tree_default(&link).expect_err("linked root");
            assert!(error.to_string().contains("linked"), "{error}");
            fs::write(dir.join("own.txt"), "own").expect("own file");
            let scan = scan_output_tree_default(&dir).expect("scan with symlink");
            assert_eq!((scan.files, scan.total), (1, 3));
            let _ = fs::remove_dir_all(outside);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_excludes_previous_archives_and_the_target() {
        let dir = temp_root("backup-members");
        let app_dir = dir.join("app-data");
        let backup_dir = app_dir.join("backups");
        let profiles = app_dir.join("profiles");
        let runtime = app_dir.join(gdl_core::APP_RUNTIME_DIR);
        fs::create_dir_all(&backup_dir).expect("backup dir");
        fs::create_dir_all(&profiles).expect("profiles dir");
        fs::create_dir_all(&runtime).expect("runtime dir");
        fs::write(runtime.join("secure-config-test.json"), "{}").expect("temporary config");
        fs::write(app_dir.join("autosave_session.json"), "{}").expect("autosave");
        fs::write(profiles.join("default.json"), "{}").expect("profile");
        fs::write(backup_dir.join("app_data_backup_old.zip"), "old").expect("old backup");
        let target = backup_dir.join("app_data_backup_new.zip");

        let members = app_data_backup_members(&app_dir, &backup_dir, &target).expect("members");
        let mut names: Vec<_> = members
            .iter()
            .filter_map(|path| {
                path.strip_prefix(&app_dir)
                    .ok()
                    .map(|rel| rel.display().to_string())
            })
            .collect();
        names.sort();
        // Windows separators only affect display here; normalize for compare.
        let names: Vec<String> = names.iter().map(|n| n.replace('\\', "/")).collect();
        assert_eq!(names, ["autosave_session.json", "profiles/default.json"]);

        write_app_data_backup(&app_dir, &backup_dir, &target, None).expect("write backup");
        let archive =
            zip::ZipArchive::new(File::open(&target).expect("open zip")).expect("read zip");
        let mut archived: Vec<String> = archive
            .file_names()
            .filter_map(Result::ok)
            .map(|name| name.into_owned())
            .collect();
        archived.sort();
        assert_eq!(archived, ["autosave_session.json", "profiles/default.json"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelled_backup_preserves_existing_target_and_leaves_no_temp() {
        let dir = temp_root("backup-cancelled-target");
        let app_dir = dir.join("app");
        fs::create_dir_all(&app_dir).expect("app dir");
        fs::write(app_dir.join("settings.json"), "{}").expect("settings");
        let target = dir.join("backup.zip");
        fs::write(&target, "existing-good-backup").expect("existing target");
        let stop = AtomicBool::new(true);
        let error = write_app_data_backup(&app_dir, &app_dir.join("backups"), &target, Some(&stop))
            .expect_err("cancelled");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            fs::read_to_string(&target).expect("target intact"),
            "existing-good-backup"
        );
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_temp_paths_are_distinct_per_call() {
        let dir = temp_root("backup-temp-distinct");
        let (_file_a, path_a) = create_temp_file(&dir, "backup.zip").expect("first temp");
        let (_file_b, path_b) = create_temp_file(&dir, "backup.zip").expect("second temp");
        assert_ne!(path_a, path_b);
        assert!(
            path_a
                .file_name()
                .expect("name")
                .to_string_lossy()
                .ends_with(".tmp")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_backup_source_does_not_create_archive() {
        let dir = temp_root("backup-missing");
        let target = dir.join("backups/latest.zip");
        let error =
            write_app_data_backup(&dir.join("missing"), &dir.join("backups"), &target, None)
                .expect_err("missing source");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!target.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn wal_sqlite_backup_is_restorable_without_sidecars() {
        let dir = temp_root("backup-wal");
        let root = dir.clone();
        let database = root.join("library.sqlite3");
        let target = root.join("backups/data.zip");
        {
            let source = rusqlite::Connection::open(&database).expect("open source db");
            source
                .execute_batch(
                    "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; \
                     CREATE TABLE fixture(value TEXT); \
                     INSERT INTO fixture VALUES('saved before backup');",
                )
                .expect("seed wal db");
            write_app_data_backup(&root, target.parent().expect("parent"), &target, None)
                .expect("write backup");
        }
        let restored = root.join("restored");
        fs::create_dir_all(&restored).expect("restored dir");
        let mut archive =
            zip::ZipArchive::new(File::open(&target).expect("open zip")).expect("read zip");
        let names: Vec<String> = archive
            .file_names()
            .filter_map(Result::ok)
            .map(|name| name.into_owned())
            .collect();
        assert!(
            !names
                .iter()
                .any(|name| name.ends_with("-wal") || name.ends_with("-shm"))
        );
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let name = entry.name().expect("entry name").into_owned();
            let destination = restored.join(&name);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).expect("entry parent");
            }
            let mut out = File::create(&destination).expect("extract entry");
            io::copy(&mut entry, &mut out).expect("copy entry");
        }
        let copy =
            rusqlite::Connection::open(restored.join("library.sqlite3")).expect("open restored db");
        let mut stmt = copy.prepare("SELECT value FROM fixture").expect("prepare");
        let values: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        assert_eq!(values, ["saved before backup"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn disk_usage_reports_the_temp_volume() {
        let dir = temp_root("disk-usage");
        let usage = disk_usage(&dir).expect("disk usage");
        assert!(usage.total > 0);
        assert!(usage.used <= usage.total);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_does_not_follow_directory_junction_outside_source() {
        let dir = temp_root("backup-junction");
        #[cfg(windows)]
        {
            use std::process::Command;
            let source = dir.join("source");
            let outside = dir.join("outside");
            fs::create_dir_all(&source).expect("source");
            fs::create_dir_all(&outside).expect("outside");
            fs::write(outside.join("external.txt"), "outside fixture").expect("outside file");
            let junction = source.join("linked");
            let status = Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&outside)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("mklink");
            if status.success() {
                let target = dir.join("backups/data.zip");
                write_app_data_backup(&source, &dir.join("backups"), &target, None)
                    .expect("write backup");
                let archive =
                    zip::ZipArchive::new(File::open(&target).expect("open zip")).expect("read zip");
                assert_eq!(archive.len(), 0);
                assert!(outside.join("external.txt").exists());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let source = dir.join("source");
            let outside = dir.join("outside");
            fs::create_dir_all(&source).expect("source");
            fs::create_dir_all(&outside).expect("outside");
            fs::write(outside.join("external.txt"), "outside fixture").expect("outside file");
            symlink(&outside, source.join("linked")).expect("symlink");
            let target = dir.join("backups/data.zip");
            write_app_data_backup(&source, &dir.join("backups"), &target, None)
                .expect("write backup");
            let archive =
                zip::ZipArchive::new(File::open(&target).expect("open zip")).expect("read zip");
            assert_eq!(archive.len(), 0);
            assert!(outside.join("external.txt").exists());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_task_thread_writes_archive() {
        let dir = temp_root("backup-thread");
        let app_dir = dir.join("app");
        fs::create_dir_all(&app_dir).expect("app dir");
        fs::write(app_dir.join("settings.json"), "{}").expect("settings");
        let target = dir.join("backup.zip");
        let mut task =
            start_app_data_backup_task(app_dir.clone(), app_dir.join("backups"), target.clone());
        assert_eq!(task.wait_outcome(), Some(FileTaskOutcome::Completed(())));
        assert!(target.is_file());
        assert_eq!(
            backup_completed_message(&target).message,
            format!("Backup created:\n{}", target.display())
        );
        let _ = fs::remove_dir_all(dir);
    }
}
