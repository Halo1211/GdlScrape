//! Filesystem and process helpers ported from `gallery_dl_app/core.py`.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_NAME: &str = "GdlScrape";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MAX_IMPORT_BYTES: u64 = 50 * 1024 * 1024;
pub const APP_RUNTIME_DIR: &str = "runtime";

/// Bounded read used by the cookies.txt validator (512 KB, as in Python).
const COOKIES_READ_BYTES: u64 = 512 * 1024;

const PROCESS_OUTPUT_HALF_BYTES: usize = 128 * 1024;

/// Copy a stream and check for cancellation between buffer-sized writes.
pub fn copy_until_cancelled(
    mut reader: impl Read,
    mut writer: impl Write,
    cancelled: impl Fn() -> bool,
) -> io::Result<()> {
    let mut buffer = [0; 64 * 1024];
    loop {
        if cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "copy cancelled"));
        }
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => writer.write_all(&buffer[..count])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Drain a process pipe without retaining more than 256 KiB of its output.
/// Keep the beginning and end of long streams for version lines and errors.
pub fn capture_process_output(mut reader: impl Read) -> Vec<u8> {
    let mut head = Vec::new();
    let mut tail = VecDeque::<u8>::new();
    let mut chunk = [0; 8192];
    let mut truncated = false;
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let (prefix, suffix) =
            chunk[..count].split_at(count.min(PROCESS_OUTPUT_HALF_BYTES - head.len()));
        head.extend_from_slice(prefix);
        let overflow = (tail.len() + suffix.len()).saturating_sub(PROCESS_OUTPUT_HALF_BYTES);
        if overflow > 0 {
            tail.drain(..overflow);
            truncated = true;
        }
        tail.extend(suffix);
    }
    if truncated {
        // Avoid emitting fragments of a diagnostic across the gap.
        head.truncate(
            head.iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |i| i + 1),
        );
        let cutoff = tail
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(tail.len(), |i| i + 1);
        tail.drain(..cutoff);
        head.extend_from_slice(b"[process output truncated]\n");
    }
    head.extend(tail);
    head
}

fn home_dir() -> Option<PathBuf> {
    preferred_home_dir(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        cfg!(windows),
    )
}

pub(crate) fn preferred_home_dir(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    is_windows: bool,
) -> Option<PathBuf> {
    let value = if is_windows {
        userprofile.or(home)
    } else {
        home.or(userprofile)
    };
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn expand_home(raw: &str) -> String {
    let home = home_dir();
    if raw == "~" {
        home.map_or_else(|| raw.to_owned(), |h| h.to_string_lossy().into_owned())
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.map_or_else(
            || raw.to_owned(),
            |h| h.join(rest).to_string_lossy().into_owned(),
        )
    } else {
        raw.to_owned()
    }
}

/// Expand `$NAME`/`${NAME}` (and `%NAME%` on Windows) like `os.path.expandvars`.
fn expand_vars(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '$' {
            if chars.get(i + 1) == Some(&'{') {
                if let Some(close) = chars[i + 2..].iter().position(|c| *c == '}')
                    && let Some(value) =
                        std::env::var_os(chars[i + 2..i + 2 + close].iter().collect::<String>())
                {
                    out.push_str(&value.to_string_lossy());
                    i += close + 3;
                    continue;
                }
            } else {
                let mut end = i + 1;
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                if end > i + 1
                    && let Some(value) =
                        std::env::var_os(chars[i + 1..end].iter().collect::<String>())
                {
                    out.push_str(&value.to_string_lossy());
                    i = end;
                    continue;
                }
            }
        } else if ch == '%'
            && cfg!(windows)
            && let Some(close) = chars[i + 1..].iter().position(|c| *c == '%')
        {
            let name: String = chars[i + 1..i + 1 + close].iter().collect();
            if !name.is_empty()
                && let Some(value) = std::env::var_os(&name)
            {
                out.push_str(&value.to_string_lossy());
                i += close + 2;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

pub fn safe_expand_path(text: &str) -> PathBuf {
    let trimmed = text.trim();
    let raw = if trimmed.is_empty() { "." } else { trimmed };
    PathBuf::from(expand_vars(&expand_home(raw)))
}

pub fn unique_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if !path.exists() {
        return path.to_path_buf();
    }
    // Keep the original file name as an OsStr: valid paths can be non-UTF-8
    // (Unix bytes, Windows unpaired surrogates) and must not collapse to "".
    let Some(file_name) = path.file_name() else {
        return path.to_path_buf();
    };
    let mut n = 2_u64;
    loop {
        let mut name = file_name.to_os_string();
        name.push(format!(".{n}"));
        let candidate = path.with_file_name(&name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

pub fn human_size(num: f64) -> String {
    let mut value = num;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 1024.0 || unit == "TB" {
            return if unit == "B" {
                format!("{} B", value.trunc() as i64)
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} TB")
}

/// Read a text database with the same size and encoding policy as Python:
/// reject oversized/binary input, decode BOM-marked UTF-32/UTF-16, then try
/// UTF-8, Windows-1252, and Latin-1 in order.
pub fn read_text_safely(path: impl AsRef<Path>) -> Result<String, String> {
    let file = File::open(path.as_ref()).map_err(|error| error.to_string())?;
    let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    if size > MAX_IMPORT_BYTES {
        return Err(format!(
            "File is too large to import as a text database ({} MB > {} MB limit).",
            size / (1024 * 1024),
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    // Re-check at the read boundary: a file can grow after stat, so the read
    // itself is bounded to MAX_IMPORT_BYTES + 1.
    let mut raw = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    if raw.len() as u64 > MAX_IMPORT_BYTES {
        return Err(format!(
            "File is too large to import as text (more than {} MB).",
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    if raw.starts_with(&[0xff, 0xfe, 0x00, 0x00]) || raw.starts_with(&[0x00, 0x00, 0xfe, 0xff]) {
        let little_endian = raw.starts_with(&[0xff, 0xfe, 0x00, 0x00]);
        let mut text = String::new();
        let (chunks, remainder) = raw[4..].as_chunks::<4>();
        if !remainder.is_empty() {
            return Err("truncated UTF-32 data".into());
        }
        for chunk in chunks {
            let word = if little_endian {
                u32::from_le_bytes(*chunk)
            } else {
                u32::from_be_bytes(*chunk)
            };
            let Some(ch) = char::from_u32(word) else {
                return Err("invalid UTF-32 text".into());
            };
            text.push(ch);
        }
        return Ok(text);
    }
    if raw.starts_with(&[0xff, 0xfe]) {
        if !(raw.len() - 2).is_multiple_of(2) {
            return Err("truncated UTF-16 data".into());
        }
        let words = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect::<Vec<_>>();
        return String::from_utf16(&words).map_err(|e| e.to_string());
    }
    if raw.starts_with(&[0xfe, 0xff]) {
        if !(raw.len() - 2).is_multiple_of(2) {
            return Err("truncated UTF-16 data".into());
        }
        let words = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_be_bytes(*b))
            .collect::<Vec<_>>();
        return String::from_utf16(&words).map_err(|e| e.to_string());
    }
    if raw.iter().take(8192).any(|b| *b == 0) {
        return Err("File appears to be binary or uses an unsupported text encoding.".into());
    }
    let body = raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw);
    if let Ok(text) = std::str::from_utf8(body) {
        return Ok(text.to_owned());
    }
    if let Some(text) = decode_cp1252(body) {
        return Ok(text);
    }
    Ok(body.iter().map(|byte| char::from(*byte)).collect())
}

/// Decode Windows-1252, returning `None` for the five bytes Python's codec
/// treats as undefined (the caller then falls back to Latin-1).
fn decode_cp1252(raw: &[u8]) -> Option<String> {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    const UNDEFINED: [u8; 5] = [0x81, 0x8d, 0x8f, 0x90, 0x9d];
    if raw.iter().any(|byte| UNDEFINED.contains(byte)) {
        return None;
    }
    Some(
        raw.iter()
            .map(|byte| match byte {
                0x80..=0x9f => HIGH[usize::from(*byte - 0x80)],
                _ => char::from(*byte),
            })
            .collect(),
    )
}

/// Recognize links and Windows junctions without following their targets.
pub fn is_link_or_reparse(metadata: &Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Lazy walker that never descends through links or junctions.
///
/// Mirrors the Python generator: the current directory is scanned fully
/// (yielding entries in filesystem order) before child directories are
/// visited, newest pushed first. Errors (for example an unreadable directory)
/// are yielded as `Err` so a partial tree is never presented as complete. The
/// root itself is validated eagerly, mirroring the Python `ValueError` for a
/// linked root.
pub struct TreeEntries {
    current: Option<(PathBuf, fs::ReadDir)>,
    pending: Vec<PathBuf>,
}

impl Iterator for TreeEntries {
    type Item = Result<(PathBuf, Metadata), String>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.current.is_none() {
                let directory = self.pending.pop()?;
                match fs::read_dir(&directory) {
                    Ok(entries) => self.current = Some((directory, entries)),
                    Err(error) => return Some(Err(error.to_string())),
                }
            }
            let (directory, entries) = self.current.as_mut()?;
            match entries.next() {
                Some(Ok(entry)) => {
                    let path = directory.join(entry.file_name());
                    let metadata = match entry.metadata() {
                        Ok(metadata) => metadata,
                        Err(error) => return Some(Err(error.to_string())),
                    };
                    if metadata.is_dir() && !is_link_or_reparse(&metadata) {
                        self.pending.push(path.clone());
                    }
                    return Some(Ok((path, metadata)));
                }
                Some(Err(error)) => return Some(Err(error.to_string())),
                None => self.current = None,
            }
        }
    }
}

pub fn iter_tree_entries(root: impl AsRef<Path>) -> Result<TreeEntries, String> {
    let root = root.as_ref().to_path_buf();
    let metadata = fs::symlink_metadata(&root).map_err(|error| error.to_string())?;
    if is_link_or_reparse(&metadata) {
        return Err("Cannot traverse a linked or reparse-point root directory".into());
    }
    Ok(TreeEntries {
        current: None,
        pending: vec![root],
    })
}

/// Probe process ownership conservatively without sending a signal.
///
/// On Windows this uses `tasklist` because the standard library exposes no
/// safe process-handle API; an uncertain probe reports `true`, exactly like
/// the Python implementation's access-denied branch, so credentials are never
/// deleted while a run may still be live.
pub fn process_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        windows_process_is_running(pid)
    }
    #[cfg(unix)]
    {
        unix_process_is_running(pid)
    }
}

#[cfg(windows)]
fn windows_process_is_running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    // SAFETY: OpenProcess returns an owned handle; it is closed on every success path.
    let handle = unsafe { OpenProcess(0x0010_0000, 0, pid) };
    if handle.is_null() {
        // Preserve the Python conservative rule for access denied/unknown errors.
        return !matches!(unsafe { GetLastError() }, 87 | 1168);
    }
    // SAFETY: handle is valid and owned by this function.
    let result = unsafe { WaitForSingleObject(handle, 0) };
    // SAFETY: handle was returned by OpenProcess and has not yet been closed.
    unsafe { CloseHandle(handle) };
    result != 0
}

#[cfg(unix)]
fn unix_process_is_running(pid: u32) -> bool {
    // Mirror `os.kill(pid, 0)` (old/gallery_dl_app/core.py): ESRCH means the
    // process is gone; EPERM and every other error mean it still exists.
    // A /proc lookup would report a live process as dead under hidepid.
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only performs error checking; it sends nothing.
    let result = unsafe { libc::kill(pid, 0) };
    if result == 0 {
        return true;
    }
    !matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    )
}

fn ensure_app_data_dirs(app_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(app_dir)?;
    fs::create_dir_all(app_dir.join("backups"))?;
    fs::create_dir_all(app_dir.join("profiles"))?;
    Ok(())
}

pub fn app_data_dir() -> io::Result<PathBuf> {
    let home = home_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Could not determine the home directory",
        )
    })?;
    let app_dir = home.join(".gallery_dl_gui_dashboard");
    ensure_app_data_dirs(&app_dir)?;
    Ok(app_dir)
}

/// Sortable `YYYYMMDD_HHMMSS` slug.
///
/// Match Python's `datetime.now().strftime(...)` local-time behavior.
pub fn timestamp_slug() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// Local `YYYY-MM-DD HH:MM:SS` timestamp.
///
/// Matches Python's `time.strftime("%Y-%m-%d %H:%M:%S")` (local time), as
/// used for the history `time` fallback in `feature_store.record_history`.
pub fn local_timestamp_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Text encoding supported by [`atomic_write_text_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf8Bom,
}

/// Write text through a unique temporary file and an atomic replace.
pub fn atomic_write_text(path: impl AsRef<Path>, text: &str) -> io::Result<()> {
    atomic_write_text_with(path, text, TextEncoding::Utf8, None, None)
}

/// Full variant of [`atomic_write_text`].
///
/// `newline` follows Python's `open` semantics: `None` translates `\n` to the
/// platform line ending, `Some("")`/`Some("\n")` leave the text untouched and
/// any other value replaces `\n`. `mode` overrides the permissions preserved
/// from an existing target.
pub fn atomic_write_text_with(
    path: impl AsRef<Path>,
    text: &str,
    encoding: TextEncoding,
    newline: Option<&str>,
    mode: Option<u32>,
) -> io::Result<()> {
    let target = path.as_ref();
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let effective_mode = mode.or_else(|| existing_mode(target));
    let temporary = temp_path_for(target);
    let result = write_and_replace(&temporary, target, text, encoding, newline, effective_mode);
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn write_and_replace(
    temporary: &Path,
    target: &Path,
    text: &str,
    encoding: TextEncoding,
    newline: Option<&str>,
    mode: Option<u32>,
) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(temporary)?;
    if let Some(mode) = mode {
        apply_mode(temporary, mode)?;
    }
    if encoding == TextEncoding::Utf8Bom {
        file.write_all(&[0xef, 0xbb, 0xbf])?;
    }
    file.write_all(translate_newlines(text, newline).as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, target)
}

fn translate_newlines(text: &str, newline: Option<&str>) -> String {
    match newline {
        Some("") | Some("\n") => text.to_owned(),
        Some(other) => text.replace('\n', other),
        None if cfg!(windows) => text.replace('\n', "\r\n"),
        None => text.to_owned(),
    }
}

fn existing_mode(target: &Path) -> Option<u32> {
    let metadata = fs::metadata(target).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        Some(if metadata.permissions().readonly() {
            0o444
        } else {
            0o666
        })
    }
}

fn apply_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        fs::set_permissions(path, permissions)
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path_for(target: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    target.with_file_name(format!(
        ".{name}.{}.{nanos}.{counter}.tmp",
        std::process::id()
    ))
}

/// Perform a bounded, lightweight Netscape cookies.txt format check.
pub fn validate_cookies_txt(path: &str) -> (bool, String) {
    if path.trim().is_empty() {
        return (false, "No cookies.txt file selected.".to_owned());
    }
    let target = safe_expand_path(path);
    if !target.exists() || !target.is_file() {
        return (false, "cookies.txt file does not exist.".to_owned());
    }
    let file = match File::open(&target) {
        Ok(file) => file,
        Err(error) => return (false, format!("Could not read cookies.txt: {error}")),
    };
    let mut raw = Vec::new();
    if let Err(error) = file.take(COOKIES_READ_BYTES).read_to_end(&mut raw) {
        return (false, format!("Could not read cookies.txt: {error}"));
    }
    let text = String::from_utf8_lossy(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw));
    for raw_line in crate::python_splitlines(&text) {
        // The last column can be an empty cookie value. Stripping its trailing
        // tab removes that column and rejects a valid Netscape cookie row.
        let mut line = raw_line.trim_start();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            line = rest;
        } else if line.starts_with('#') {
            continue;
        }
        if line.split('\t').count() >= 7 {
            return (true, "Netscape cookies.txt format detected.".to_owned());
        }
    }
    (
        false,
        "No Netscape-format cookie rows were found (expected 7 tab-separated columns).".to_owned(),
    )
}

fn detect_config_path_for(
    is_windows: bool,
    home: &Path,
    appdata: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if is_windows {
        let appdata =
            appdata.map_or_else(|| home.join("AppData").join("Roaming"), Path::to_path_buf);
        candidates.push(appdata.join("gallery-dl").join("config.json"));
        candidates.push(home.join("gallery-dl").join("config.json"));
        candidates.push(home.join("gallery-dl.conf"));
        candidates.push(home.join(".config").join("gallery-dl").join("config.json"));
    } else {
        let xdg = xdg_config_home.map_or_else(|| home.join(".config"), Path::to_path_buf);
        candidates.push(xdg.join("gallery-dl").join("config.json"));
        candidates.push(home.join(".gallery-dl.conf"));
        candidates.push(PathBuf::from("/etc/gallery-dl.conf"));
    }
    for path in &candidates {
        if path.is_file() {
            return Some(path.to_string_lossy().into_owned());
        }
    }
    candidates
        .first()
        .map(|path| path.to_string_lossy().into_owned())
}

pub fn detect_config_path() -> Option<String> {
    let home = home_dir()?;
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    detect_config_path_for(
        cfg!(windows),
        &home,
        appdata.as_deref(),
        xdg_config_home.as_deref(),
    )
}

fn spawn_opener(program: &str, path: &Path) -> bool {
    match std::process::Command::new(program).arg(path).spawn() {
        // Reap the child so it does not linger as a zombie on Unix.
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

/// Open a file/folder with the OS handler, returning `false` on failure.
pub fn open_path(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    if !path.exists() {
        return false;
    }
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    spawn_opener(program, path)
}

fn find_executable(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
            .split(';')
            .map(str::trim)
            .filter(|extension| !extension.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    for directory in std::env::split_paths(&path_var) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let direct = directory.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        for extension in &extensions {
            let candidate = directory.join(format!("{name}{extension}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Availability of the external programs the Rust port shells out to.
///
/// The Python version reports importable Python packages; the Rust GUI has no
/// Python runtime dependencies, so only external executables are probed.
pub fn dependency_status() -> BTreeMap<String, bool> {
    let mut status = BTreeMap::new();
    status.insert(
        "gallery-dl".to_owned(),
        find_executable("gallery-dl").is_some() || find_executable("gallery-dl.exe").is_some(),
    );
    status.insert("yt-dlp".to_owned(), find_executable("yt-dlp").is_some());
    status.insert("FFmpeg".to_owned(), find_executable("ffmpeg").is_some());
    status.insert("mkvmerge".to_owned(), find_executable("mkvmerge").is_some());
    status.insert(
        "7z/7za/7zz".to_owned(),
        ["7z", "7za", "7zz"]
            .iter()
            .any(|name| find_executable(name).is_some()),
    );
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-core-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn formats_human_sizes() {
        assert_eq!(human_size(1.0), "1 B");
        assert_eq!(human_size(1.9), "1 B");
        assert_eq!(human_size(1536.0), "1.5 KB");
    }

    #[test]
    fn expands_empty_to_dot() {
        assert_eq!(safe_expand_path(""), PathBuf::from("."));
    }

    #[test]
    fn opening_a_missing_path_reports_failure() {
        let missing = std::env::temp_dir().join(format!("gdl-missing-open-{}", std::process::id()));
        assert!(!open_path(missing));
    }

    #[test]
    fn expands_environment_variables() {
        let path = std::env::var_os("PATH").expect("PATH is set");
        assert_eq!(safe_expand_path("$PATH"), PathBuf::from(&path));
        assert_eq!(
            safe_expand_path("${PATH}/sub"),
            PathBuf::from(&path).join("sub")
        );
    }

    #[test]
    fn windows_home_prefers_userprofile_over_home() {
        let home = Some(std::ffi::OsString::from(r"D:\FakeHome"));
        let userprofile = Some(std::ffi::OsString::from(r"C:\Users\Bob"));
        assert_eq!(
            preferred_home_dir(home.clone(), userprofile.clone(), true),
            Some(PathBuf::from(r"C:\Users\Bob"))
        );
        assert_eq!(
            preferred_home_dir(home.clone(), userprofile, false),
            Some(PathBuf::from(r"D:\FakeHome"))
        );
        assert_eq!(
            preferred_home_dir(
                Some(std::ffi::OsString::new()),
                Some(std::ffi::OsString::from(r"C:\Users\Bob")),
                true
            ),
            Some(PathBuf::from(r"C:\Users\Bob"))
        );
    }

    #[test]
    fn leaves_unknown_variables_literal() {
        assert_eq!(
            safe_expand_path("$GDL_CORE_DOES_NOT_EXIST/x"),
            PathBuf::from("$GDL_CORE_DOES_NOT_EXIST/x")
        );
    }

    #[test]
    fn truncated_bom_encoded_text_is_rejected() {
        let dir = temp_dir("truncated-text");
        for (name, bytes) in [
            ("utf16", vec![0xff, 0xfe, b'A', 0]),
            ("utf16-odd", vec![0xff, 0xfe, b'A', 0, b'X']),
            ("utf32", vec![0xff, 0xfe, 0, 0, b'A', 0, 0, 0, b'X']),
        ] {
            let path = dir.join(name);
            fs::write(&path, bytes).expect("fixture");
            if name != "utf16" {
                assert!(read_text_safely(&path).is_err(), "{name}");
            }
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellable_copy_stops_between_writes() {
        let data = vec![1; 128 * 1024];
        let mut received = Vec::new();
        let checks = std::cell::Cell::new(0);
        let error = copy_until_cancelled(data.as_slice(), &mut received, || {
            let count = checks.get();
            checks.set(count + 1);
            count != 0
        })
        .expect_err("cancel after first write");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!received.is_empty());
        assert!(received.len() < data.len());
    }

    #[test]
    fn cookies_validator_recognizes_python_line_separators() {
        let dir = temp_dir("cookie-line-separators");
        let path = dir.join("cookies.txt");
        fs::write(
            &path,
            format!(
                "# comment{}example.com\tTRUE\t/\tFALSE\t0\tname\tvalue",
                '\u{000c}'
            ),
        )
        .expect("cookies");
        assert!(validate_cookies_txt(path.to_string_lossy().as_ref()).0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unique_nonexisting_is_unchanged() {
        let p = PathBuf::from("not-existing-gdl-core");
        assert_eq!(unique_path(&p), p);
    }

    #[test]
    fn unique_existing_gets_number_suffix() {
        let dir = temp_dir("unique");
        let path = dir.join("artifact.txt");
        fs::write(&path, "x").expect("write");
        assert_eq!(unique_path(&path), dir.join("artifact.txt.2"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn regular_file_is_not_a_link() {
        let dir = temp_dir("link");
        let path = dir.join("plain.txt");
        fs::write(&path, "x").expect("write");
        let metadata = fs::symlink_metadata(&path).expect("metadata");
        assert!(!is_link_or_reparse(&metadata));
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_a_link() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("symlink");
        let target = dir.join("target.txt");
        fs::write(&target, "x").expect("write");
        let link = dir.join("link.txt");
        symlink(&target, &link).expect("symlink");
        let metadata = fs::symlink_metadata(&link).expect("metadata");
        assert!(is_link_or_reparse(&metadata));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn tree_walk_visits_nested_entries() {
        let dir = temp_dir("tree");
        fs::create_dir_all(dir.join("a/b")).expect("mkdir");
        fs::write(dir.join("a/b/file.txt"), "x").expect("write");
        fs::write(dir.join("top.txt"), "x").expect("write");
        let entries = iter_tree_entries(&dir).expect("walk");
        let paths = entries
            .map(|entry| entry.expect("entry").0)
            .collect::<Vec<_>>();
        assert!(paths.contains(&dir.join("top.txt")));
        assert!(paths.contains(&dir.join("a/b/file.txt")));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn tree_walk_rejects_missing_root() {
        let dir = temp_dir("tree-missing");
        let missing = dir.join("missing");
        assert!(iter_tree_entries(&missing).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn tree_walk_does_not_descend_into_links() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("tree-link");
        let outside = temp_dir("tree-outside");
        fs::write(outside.join("private.txt"), "x").expect("write");
        symlink(&outside, dir.join("linked")).expect("symlink");
        let paths = iter_tree_entries(&dir)
            .expect("walk")
            .map(|entry| entry.expect("entry").0)
            .collect::<Vec<_>>();
        assert!(paths.contains(&dir.join("linked")));
        assert!(!paths.contains(&outside.join("private.txt")));
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(outside);
    }

    #[cfg(unix)]
    #[test]
    fn tree_walk_rejects_linked_root() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("tree-root");
        let target = dir.join("target");
        fs::create_dir_all(&target).expect("mkdir");
        let link = dir.join("root-link");
        symlink(&target, &link).expect("symlink");
        assert!(iter_tree_entries(&link).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn process_probe_handles_self_and_zero() {
        assert!(!process_is_running(0));
        assert!(process_is_running(std::process::id()));
    }

    #[test]
    fn process_probe_detects_live_and_exited_child() {
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn child");
        #[cfg(unix)]
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn child");
        assert!(process_is_running(child.id()));
        let _ = child.kill();
        let _ = child.wait();
        assert!(!process_is_running(child.id()));
    }

    #[test]
    fn app_data_directories_are_created() {
        let dir = temp_dir("appdata");
        ensure_app_data_dirs(&dir).expect("create");
        assert!(dir.join("backups").is_dir());
        assert!(dir.join("profiles").is_dir());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn local_timestamp_string_has_history_shape() {
        let value = local_timestamp_string();
        assert_eq!(value.len(), 19);
        assert_eq!(value.as_bytes()[4], b'-');
        assert_eq!(value.as_bytes()[10], b' ');
        assert_eq!(value.as_bytes()[13], b':');
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | ' ' | ':'))
        );
    }

    #[test]
    fn timestamp_slug_is_sortable() {
        let slug = timestamp_slug();
        assert_eq!(slug.len(), 15);
        assert_eq!(slug.as_bytes()[8], b'_');
        assert!(
            slug.chars()
                .filter(|c| *c != '_')
                .all(|c| c.is_ascii_digit())
        );
    }

    #[test]
    fn atomic_write_creates_and_replaces() {
        let dir = temp_dir("atomic");
        let path = dir.join("nested/session.json");
        atomic_write_text(&path, "first").expect("write");
        assert_eq!(fs::read_to_string(&path).expect("read"), "first");
        atomic_write_text(&path, "second").expect("rewrite");
        assert_eq!(fs::read_to_string(&path).expect("read"), "second");
        assert!(
            fs::read_dir(path.parent().expect("parent"))
                .expect("list")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn process_output_capture_keeps_short_output_and_drains_large_output() {
        let short = b"first line\nlast line";
        assert_eq!(capture_process_output(&short[..]), short);

        let mut large = b"version 1\n".to_vec();
        large.extend(std::iter::repeat_n(b'x', PROCESS_OUTPUT_HALF_BYTES * 3));
        large.extend_from_slice(b"\nfinal diagnostic\n");
        let mut reader = io::Cursor::new(&large);
        assert_eq!(
            capture_process_output(&mut reader),
            b"version 1\n[process output truncated]\nfinal diagnostic\n"
        );
        assert_eq!(reader.position(), large.len() as u64);
    }

    #[test]
    fn atomic_write_supports_bom_and_custom_newlines() {
        let dir = temp_dir("atomic-bom");
        let path = dir.join("export.csv");
        atomic_write_text_with(&path, "a\nb\n", TextEncoding::Utf8Bom, Some(""), None)
            .expect("write");
        let raw = fs::read(&path).expect("read");
        assert_eq!(raw, b"\xef\xbb\xbfa\nb\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn atomic_write_preserves_existing_mode() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = temp_dir("atomic-mode");
            let path = dir.join("config.json");
            fs::write(&path, "old").expect("write");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
            atomic_write_text(&path, "new").expect("rewrite");
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o7777;
            assert_eq!(mode, 0o600);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn atomic_writes_use_distinct_temporary_files() {
        let target = PathBuf::from("session.json");
        assert_ne!(temp_path_for(&target), temp_path_for(&target));
    }

    #[test]
    fn cookie_validator_accepts_netscape_rows() {
        let dir = temp_dir("cookies");
        let valid = dir.join("cookies.txt");
        fs::write(
            &valid,
            "# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tTRUE\t0\tsession\tvalue\n",
        )
        .expect("write");
        let invalid = dir.join("cookies.json");
        fs::write(&invalid, "{\"session\": \"value\"}").expect("write");
        assert!(validate_cookies_txt(&valid.to_string_lossy()).0);
        assert!(!validate_cookies_txt(&invalid.to_string_lossy()).0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cookie_validator_accepts_httponly_and_empty_values() {
        let dir = temp_dir("cookies-empty");
        for (name, prefix) in [("plain.txt", ""), ("http_only.txt", "#HttpOnly_")] {
            let path = dir.join(name);
            let mut file = File::create(&path).expect("create");
            writeln!(file, "{prefix}.example.com\tTRUE\t/\tFALSE\t0\tname\t").expect("write");
            assert!(validate_cookies_txt(&path.to_string_lossy()).0);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cookie_validator_reports_missing_files() {
        assert!(!validate_cookies_txt("").0);
        assert!(!validate_cookies_txt("definitely-missing-cookies.txt").0);
    }

    #[test]
    fn utf32_text_database_is_decoded_without_nul_characters() {
        let dir = temp_dir("utf32");
        let path = dir.join("utf32.txt");
        let expected = "https://example.com/gallery/123\n";
        let mut raw = vec![0xff, 0xfe, 0x00, 0x00];
        for word in expected.encode_utf16() {
            raw.extend_from_slice(&u32::from(word).to_le_bytes());
        }
        fs::write(&path, raw).expect("write");
        let decoded = read_text_safely(&path).expect("decode");
        assert_eq!(decoded, expected);
        assert!(!decoded.contains('\0'));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn utf16_bom_is_decoded() {
        let dir = temp_dir("utf16");
        let path = dir.join("utf16.txt");
        let expected = "https://example.com/ü\n";
        let mut raw = vec![0xff, 0xfe];
        for word in expected.encode_utf16() {
            raw.extend_from_slice(&word.to_le_bytes());
        }
        fs::write(&path, raw).expect("write");
        assert_eq!(read_text_safely(&path).expect("decode"), expected);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn non_utf8_text_falls_back_to_cp1252_then_latin1() {
        let dir = temp_dir("encodings");
        let cp1252 = dir.join("cp1252.txt");
        // 0x93/0x94 are curly quotes in Windows-1252.
        fs::write(&cp1252, [b'a', 0x93, b'b', 0x94, b'c']).expect("write");
        assert_eq!(read_text_safely(&cp1252).expect("cp1252"), "a“b”c");
        let latin1 = dir.join("latin1.txt");
        // 0x81 is undefined in Windows-1252, so Latin-1 is used.
        fs::write(&latin1, [b'a', 0x81, b'b']).expect("write");
        assert_eq!(read_text_safely(&latin1).expect("latin1"), "a\u{81}b");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn binary_and_oversized_files_are_rejected() {
        let dir = temp_dir("binary");
        let binary = dir.join("binary.bin");
        fs::write(&binary, [b'a', 0x00, b'b']).expect("write");
        assert!(read_text_safely(&binary).is_err());
        let oversized = dir.join("huge.txt");
        let file = File::create(&oversized).expect("create");
        file.set_len(MAX_IMPORT_BYTES + 1).expect("set len");
        let error = read_text_safely(&oversized).expect_err("oversized");
        assert!(error.contains("too large"), "{error}");
        assert!(read_text_safely(dir.join("missing.txt")).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn config_detection_prefers_existing_windows_home_file() {
        let dir = temp_dir("config-path");
        let home = dir.join("home");
        let expected = home.join("gallery-dl").join("config.json");
        fs::create_dir_all(expected.parent().expect("parent")).expect("mkdir");
        fs::write(&expected, "{}").expect("write");
        let detected = detect_config_path_for(true, &home, Some(&dir.join("appdata")), None)
            .expect("detected");
        assert_eq!(detected, expected.to_string_lossy());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn config_detection_falls_back_to_first_candidate() {
        let home = PathBuf::from("C:/Users/example");
        let detected = detect_config_path_for(true, &home, Some(Path::new("C:/AppData")), None)
            .expect("detected");
        assert_eq!(
            detected,
            PathBuf::from("C:/AppData")
                .join("gallery-dl")
                .join("config.json")
                .to_string_lossy()
        );
        let unix = detect_config_path_for(false, &home, None, None).expect("detected");
        assert_eq!(
            unix,
            home.join(".config")
                .join("gallery-dl")
                .join("config.json")
                .to_string_lossy()
        );
    }

    #[test]
    fn opener_failure_returns_false() {
        assert!(!spawn_opener(
            "gdl-core-definitely-missing-opener",
            Path::new(".")
        ));
    }

    #[test]
    fn dependency_status_reports_known_keys() {
        let status = dependency_status();
        for key in ["gallery-dl", "yt-dlp", "FFmpeg", "mkvmerge", "7z/7za/7zz"] {
            assert!(status.contains_key(key), "missing {key}");
        }
    }
}
