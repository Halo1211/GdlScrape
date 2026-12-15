//! Command construction and parsing helpers ported from `gallery_dl_app/core.py`.
//!
//! The functions here build and inspect argument lists only; they never invoke
//! a shell. Splitting, quoting, executable discovery, and destination cleanup
//! follow the Python `@cfg`-equivalent platform split of the source module:
//! Windows uses `CommandLineToArgvW`/`list2cmdline` rules, other platforms use
//! POSIX `shlex` rules.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::io::{Read, Seek, SeekFrom};

use crate::DownloadJob;

/// Internal engine flag forwarded to gallery-dl (`GDL_ENGINE_FLAG` in Python).
pub const GDL_ENGINE_FLAG: &str = "--gallery-dl";

/// Short options that never consume a following value
/// (`GALLERY_DL_SHORT_ZERO_VALUE_CHARS` in Python).
pub const GALLERY_DL_SHORT_ZERO_VALUE_CHARS: &str = "46EGJKSUghjqsvw";

/// Options that consume every following token up to `--`
/// (`GALLERY_DL_VARIADIC_VALUE_FLAGS` in Python).
pub const GALLERY_DL_VARIADIC_VALUE_FLAGS: &[&str] = &["--list-extractors"];

/// Number of following argv values consumed by each gallery-dl option
/// (`GALLERY_DL_OPTION_VALUE_COUNTS` in Python).
pub const GALLERY_DL_OPTION_VALUE_COUNTS: &[(&str, usize)] = &[
    ("-f", 1),
    ("--filename", 1),
    ("-d", 1),
    ("--destination", 1),
    ("-D", 1),
    ("--directory", 1),
    ("--restrict-filenames", 1),
    ("-X", 1),
    ("--extractors", 1),
    ("-a", 1),
    ("--user-agent", 1),
    ("--clear-cache", 1),
    ("-i", 1),
    ("--input-file", 1),
    ("-I", 1),
    ("--input-file-comment", 1),
    ("-x", 1),
    ("--input-file-delete", 1),
    ("-e", 1),
    ("--error-file", 1),
    ("-N", 1),
    ("--print", 1),
    ("--Print", 1),
    ("--print-to-file", 2),
    ("--Print-to-file", 2),
    ("--list-extractors", 1),
    ("--write-log", 1),
    ("--write-unsupported", 1),
    ("--xff", 1),
    ("-R", 1),
    ("--retries", 1),
    ("--http-timeout", 1),
    ("--proxy", 1),
    ("--source-address", 1),
    ("-r", 1),
    ("--limit-rate", 1),
    ("--chunk-size", 1),
    ("--sleep", 1),
    ("--sleep-request", 1),
    ("--sleep-extractor", 1),
    ("-o", 1),
    ("--option", 1),
    ("-c", 1),
    ("--config", 1),
    ("--config-yaml", 1),
    ("--config-toml", 1),
    ("--config-json", 1),
    ("--config-type", 1),
    ("--cache-file", 1),
    ("--cache-show", 1),
    ("--cache-clear", 1),
    ("-u", 1),
    ("--username", 1),
    ("-p", 1),
    ("--password", 1),
    ("-C", 1),
    ("--cookies", 1),
    ("--cookies-export", 1),
    ("--cookies-from-browser", 1),
    ("-A", 1),
    ("--abort", 1),
    ("-T", 1),
    ("--terminate", 1),
    ("--filesize-min", 1),
    ("--filesize-max", 1),
    ("--download-archive", 1),
    ("--blacklist", 1),
    ("--whitelist", 1),
    ("--tags-blacklist", 1),
    ("--tags-whitelist", 1),
    ("--range", 1),
    ("--chapter-range", 1),
    ("--file-range", 1),
    ("--image-range", 1),
    ("--filter", 1),
    ("--chapter-filter", 1),
    ("--file-filter", 1),
    ("--image-filter", 1),
    ("-P", 1),
    ("--postprocessor", 1),
    ("-O", 1),
    ("--postprocessor-option", 1),
    ("--mtime", 1),
    ("--rename", 1),
    ("--rename-to", 1),
    ("--ugoira", 1),
    ("--exec", 1),
    ("--exec-after", 1),
    ("--referer", 1),
    ("--header", 1),
    ("--date-after", 1),
    ("--date-before", 1),
    ("--post-filter", 1),
    ("--child-filter", 1),
    ("--post-range", 1),
    ("--child-range", 1),
    ("--sleep-429", 1),
    ("--sleep-skip", 1),
    ("--sleep-retries", 1),
];

/// Number of values the named gallery-dl option consumes (0 when unknown).
pub fn gallery_dl_option_value_count(flag: &str) -> usize {
    GALLERY_DL_OPTION_VALUE_COUNTS
        .iter()
        .find_map(|(name, count)| (*name == flag).then_some(*count))
        .unwrap_or(0)
}

fn is_variadic_flag(flag: &str) -> bool {
    GALLERY_DL_VARIADIC_VALUE_FLAGS.contains(&flag)
}

/// Split `flag=value` the way Python's `str.partition("=")` does.
fn split_equals(token: &str) -> (&str, bool) {
    match token.find('=') {
        Some(index) => (&token[..index], true),
        None => (token, false),
    }
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

fn join_for_preview(parts: &[String]) -> String {
    parts
        .iter()
        .map(|part| quote_arg_for_preview(part))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Append extra arguments to a command string, inserting them before a
/// standalone `--` boundary when one is present.
pub fn append_extra_args_to_command(command: &str, extra: &str) -> String {
    let extra_args = split_command(extra);
    if extra_args.is_empty() {
        return command.to_owned();
    }
    let mut tokens = split_command(command);
    if let Some(boundary) = tokens.iter().position(|token| token == "--") {
        tokens.splice(boundary..boundary, extra_args);
        return join_for_preview(&tokens);
    }
    format!("{} {}", command.trim_end(), join_for_preview(&extra_args))
}

/// Append extra arguments only to job rows of a database text, preserving
/// comment lines, blank lines, and other spacing.
pub fn append_extra_args_to_database_text(text: &str, extra: &str) -> String {
    let mut output = Vec::new();
    for line in python_splitlines(text) {
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') {
            output.push(line);
        } else {
            output.push(append_extra_args_to_command(&line, extra));
        }
    }
    output.join("\n")
}

/// Split text the way Python's `str.splitlines()` does (no trailing empty
/// line for a final newline, `\\r\\n` treated as one break).
fn python_splitlines(text: &str) -> Vec<String> {
    fn is_line_break(c: char) -> bool {
        matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        )
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_line_break(c) {
            if c == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Return a runnable command string with `-d destination` prepended without
/// dropping shorthand arguments already present on the job row.
pub fn command_with_destination(job: &DownloadJob, destination: &str) -> String {
    let tokens = split_command(&job.raw);
    let args = if job.is_command {
        strip_gallery_dl_invocation(&tokens)
    } else if tokens.is_empty() {
        vec![job.raw.clone()]
    } else {
        tokens
    };
    let mut parts = vec![
        "gallery-dl".to_owned(),
        "-d".to_owned(),
        destination.to_owned(),
    ];
    parts.extend(args);
    join_for_preview(&parts)
}

/// Remove one pair of wrapping single/double quotes after trimming.
pub fn _strip_wrapping_quotes(text: &str) -> String {
    let trimmed = text.trim();
    if char_len(trimmed) >= 2
        && let (Some(first), Some(last)) = (trimmed.chars().next(), trimmed.chars().next_back())
        && first == last
        && (first == '\'' || first == '"')
    {
        return trimmed[1..trimmed.len() - 1].to_owned();
    }
    trimmed.to_owned()
}

/// Rust-style alias for [`_strip_wrapping_quotes`].
#[doc(hidden)]
pub fn strip_wrapping_quotes(text: &str) -> String {
    _strip_wrapping_quotes(text)
}

/// Parse a Windows command line with the same rules `CommandLineToArgvW`
/// applies, including its special first-argument handling: a quoted first
/// argument ends at its closing quote, an unquoted first argument ends at the
/// first space/tab, and both keep their characters literally. Remaining
/// arguments follow the usual MSVC rules (backslash runs before a quote,
/// `""` inside a quoted argument producing one literal quote and leaving
/// quoted mode). Implemented in safe Rust so it is testable everywhere; on
/// Windows Python calls the real API, which this mirrors for command lines
/// built by `quote_arg_for_preview`/`subprocess.list2cmdline` and for normal
/// hand-written commands.
pub fn _windows_cmdline_to_argv(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut result = Vec::new();
    let mut i = 0_usize;

    // First argument: CommandLineToArgvW handles the program name specially.
    let mut first = String::new();
    if chars.first() == Some(&'"') {
        i += 1;
        while i < len && chars[i] != '"' {
            first.push(chars[i]);
            i += 1;
        }
        if i < len {
            i += 1;
        }
    } else {
        // The program name ends at any character <= U+0020 (including CR/LF);
        // exactly that one terminator is consumed.
        while i < len && chars[i] > ' ' {
            first.push(chars[i]);
            i += 1;
        }
        if i < len {
            i += 1;
        }
    }
    result.push(first);

    let mut token = String::new();
    let mut active = false;
    let mut in_quotes = false;
    while i < len {
        let c = chars[i];
        if c == '\\' {
            let start = i;
            while i < len && chars[i] == '\\' {
                i += 1;
            }
            let count = i - start;
            if i < len && chars[i] == '"' {
                for _ in 0..count / 2 {
                    token.push('\\');
                }
                if count % 2 == 1 {
                    token.push('"');
                } else if in_quotes && chars.get(i + 1).is_some_and(|next| *next == '"') {
                    token.push('"');
                    i += 1;
                    in_quotes = false;
                } else {
                    in_quotes = !in_quotes;
                }
                i += 1;
            } else {
                for _ in 0..count {
                    token.push('\\');
                }
            }
            active = true;
            continue;
        }
        match c {
            '"' => {
                if in_quotes && chars.get(i + 1).is_some_and(|next| *next == '"') {
                    token.push('"');
                    i += 1;
                    in_quotes = false;
                } else {
                    in_quotes = !in_quotes;
                }
                active = true;
                i += 1;
            }
            ' ' | '\t' if !in_quotes => {
                if active {
                    result.push(std::mem::take(&mut token));
                    active = false;
                }
                i += 1;
            }
            _ => {
                token.push(c);
                active = true;
                i += 1;
            }
        }
    }
    if active {
        result.push(token);
    }
    result
}

/// Rust-style alias for [`_windows_cmdline_to_argv`].
#[doc(hidden)]
pub fn windows_cmdline_to_argv(text: &str) -> Vec<String> {
    _windows_cmdline_to_argv(text)
}

/// Parse with the real `CommandLineToArgvW`, exactly like the Python app.
/// Returns `None` when the API fails (Python then falls back to `shlex`).
#[cfg(windows)]
fn native_windows_cmdline_to_argv(text: &str) -> Option<Vec<String>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut argc: i32 = 0;
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 string that outlives the
    // call, and `argc` is a valid out-pointer.
    let argv = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut argc) };
    if argv.is_null() {
        return None;
    }
    let count = usize::try_from(argc).unwrap_or(0);
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        // SAFETY: the API returned `argc` valid pointers to NUL-terminated
        // UTF-16 strings inside one allocation that we free below.
        let arg = unsafe {
            let ptr = *argv.add(index);
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        };
        out.push(arg);
    }
    // SAFETY: `argv` was allocated by CommandLineToArgvW and is freed once.
    unsafe {
        LocalFree(argv.cast());
    }
    Some(out)
}

/// POSIX `shlex.split(text, posix=True)` equivalent. Returns `None` on the
/// same errors Python raises (`No closing quotation`, `No escaped character`)
/// so the caller can fall back to plain whitespace splitting.
#[doc(hidden)]
pub fn posix_split(text: &str) -> Option<Vec<String>> {
    let mut result = Vec::new();
    let mut token = String::new();
    let mut active = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in text.chars() {
        if escaped {
            if quote == Some('"') && c != '"' && c != '\\' {
                token.push('\\');
            }
            token.push(c);
            escaped = false;
            active = true;
            continue;
        }
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    token.push(c);
                }
                active = true;
            }
            Some('"') => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    escaped = true;
                } else {
                    token.push(c);
                }
                active = true;
            }
            _ => {
                if c == '\\' {
                    escaped = true;
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                    active = true;
                } else if c.is_whitespace() {
                    if active {
                        result.push(std::mem::take(&mut token));
                        active = false;
                    }
                } else {
                    token.push(c);
                    active = true;
                }
            }
        }
    }
    if escaped || quote.is_some() {
        return None;
    }
    if active {
        result.push(token);
    }
    Some(result)
}

/// Split shell-like input into argv without invoking a shell. Windows input
/// is parsed with `CommandLineToArgvW` rules; other platforms use POSIX
/// `shlex` rules. Unparseable POSIX input falls back to plain whitespace
/// splitting, mirroring the Python `except` chain.
pub fn split_command(input: &str) -> Vec<String> {
    let text = input.trim();
    if text.is_empty() {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        native_windows_cmdline_to_argv(text).unwrap_or_else(|| match posix_split(text) {
            Some(tokens) => tokens,
            None => text.split_whitespace().map(str::to_owned).collect(),
        })
    }
    #[cfg(not(windows))]
    {
        match posix_split(text) {
            Some(tokens) => tokens,
            None => text.split_whitespace().map(str::to_owned).collect(),
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    crate::fsutil::preferred_home_dir(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        cfg!(windows),
    )
}

/// `os.path.expanduser` equivalent for `~` and `~/...` / `~\...` forms.
fn expand_user(text: &str) -> String {
    if text == "~" {
        return home_dir().map_or_else(
            || text.to_owned(),
            |home| home.to_string_lossy().into_owned(),
        );
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return home_dir().map_or_else(
            || text.to_owned(),
            |home| home.join(rest).to_string_lossy().into_owned(),
        );
    }
    #[cfg(windows)]
    if let Some(rest) = text.strip_prefix('~')
        && let Some((user, suffix)) = rest.split_once(['/', '\\'])
        && !user.is_empty()
        && let Some(parent) = home_dir().and_then(|home| home.parent().map(Path::to_path_buf))
    {
        return parent
            .join(user)
            .join(suffix)
            .to_string_lossy()
            .into_owned();
    }
    text.to_owned()
}

/// `ntpath.expandvars` equivalent (`%VAR%`, `$VAR`, and `${VAR}`).
#[cfg(windows)]
fn expand_vars(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0_usize;
    while i < chars.len() {
        if chars[i] == '%' {
            let replacement = (i + 1..chars.len())
                .find(|&j| chars[j] == '%')
                .and_then(|end| {
                    let name: String = chars[i + 1..end].iter().collect();
                    (!name.is_empty())
                        .then(|| std::env::var(&name).ok().map(|value| (value, end)))
                        .flatten()
                });
            if let Some((value, end)) = replacement {
                out.push_str(&value);
                i = end + 1;
                continue;
            }
            out.push('%');
            i += 1;
        } else if chars[i] == '$' {
            let braced = chars.get(i + 1) == Some(&'{');
            let start = i + if braced { 2 } else { 1 };
            let mut end = start;
            if braced {
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
            } else {
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
            }
            let valid = end > start && (!braced || chars.get(end) == Some(&'}'));
            let name: String = chars[start..end].iter().collect();
            if valid && let Ok(value) = std::env::var(&name) {
                out.push_str(&value);
                i = end + usize::from(braced);
            } else {
                out.push('$');
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `os.path.expandvars` equivalent on POSIX (`$VAR` / `${VAR}`, undefined
/// variables left untouched).
#[cfg(not(windows))]
fn expand_vars(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0_usize;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'{') {
            let replacement = (i + 2..chars.len())
                .find(|&j| chars[j] == '}')
                .and_then(|end| {
                    let name: String = chars[i + 2..end].iter().collect();
                    (!name.is_empty())
                        .then(|| std::env::var(&name).ok().map(|value| (value, end)))
                        .flatten()
                });
            if let Some((value, end)) = replacement {
                out.push_str(&value);
                i = end + 1;
                continue;
            }
            out.push('$');
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
            end += 1;
        }
        let first_ok = chars
            .get(start)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_');
        if first_ok && end > start {
            let name: String = chars[start..end].iter().collect();
            if let Ok(value) = std::env::var(&name) {
                out.push_str(&value);
                i = end;
                continue;
            }
            out.push('$');
            out.push_str(&name);
            i = end;
        } else {
            out.push('$');
            i += 1;
        }
    }
    out
}

fn expand_vars_and_user(text: &str) -> String {
    expand_vars(&expand_user(text))
}

/// Convert a command string to argv, expanding environment variables and a
/// leading `~` in the executable only. A command that is exactly one existing
/// file path yields that single expanded path.
pub fn command_string_to_argv(command: Option<&str>) -> Vec<String> {
    let Some(command) = command.filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let command = command.trim();
    let inner = _strip_wrapping_quotes(command);
    let raw = if inner.trim().is_empty() {
        "."
    } else {
        inner.as_str()
    };
    let candidate = PathBuf::from(expand_vars_and_user(raw));
    if candidate.is_file() {
        return vec![candidate.to_string_lossy().into_owned()];
    }
    let mut argv = split_command(command);
    if let Some(first) = argv.first_mut() {
        *first = expand_vars_and_user(first);
    }
    argv
}

/// Whether `path` is a regular file that can be executed. On Windows `.bat`/
/// `.cmd`/`.com` files pass by suffix and `.exe` files must carry a valid PE
/// header; on POSIX the executable permission bit is required.
pub fn _executable_file_available(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    platform_executable_file_available(path)
}

#[cfg(unix)]
fn platform_executable_file_available(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn platform_executable_file_available(path: &Path) -> bool {
    let suffix = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    if matches!(suffix.as_str(), ".bat" | ".cmd" | ".com") {
        return true;
    }
    if suffix != ".exe" {
        return false;
    }
    // Windows treats arbitrary bytes named .exe as a file, but
    // CreateProcess rejects them. Check the inexpensive PE header before
    // marking the GUI ready.
    let Ok(mut stream) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0_u8; 64];
    if stream.read_exact(&mut header).is_err() || &header[..2] != b"MZ" {
        return false;
    }
    let pe_offset = u32::from_le_bytes([header[60], header[61], header[62], header[63]]);
    if !(64..=16 * 1024 * 1024).contains(&pe_offset) {
        return false;
    }
    if stream.seek(SeekFrom::Start(u64::from(pe_offset))).is_err() {
        return false;
    }
    let mut signature = [0_u8; 4];
    stream.read_exact(&mut signature).is_ok() && &signature == b"PE\0\0"
}

#[cfg(not(any(unix, windows)))]
fn platform_executable_file_available(_path: &Path) -> bool {
    true
}

/// Rust-style alias for [`_executable_file_available`].
#[doc(hidden)]
pub fn executable_file_available(path: &Path) -> bool {
    _executable_file_available(path)
}

#[cfg(windows)]
fn which_candidates(directory: &Path, name: &str) -> Vec<PathBuf> {
    if Path::new(name).extension().is_some() {
        return vec![directory.join(name)];
    }
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let mut candidates = Vec::new();
    for ext in pathext.split(';') {
        let ext = ext.trim();
        if ext.is_empty() {
            continue;
        }
        let ext = if ext.starts_with('.') {
            ext.to_owned()
        } else {
            format!(".{ext}")
        };
        candidates.push(directory.join(format!("{name}{ext}")));
    }
    candidates
}

#[cfg(not(windows))]
fn which_candidates(directory: &Path, name: &str) -> Vec<PathBuf> {
    vec![directory.join(name)]
}

/// `shutil.which` equivalent restricted to executable files.
fn executable_which(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path_var) {
        for candidate in which_candidates(&directory, name) {
            if _executable_file_available(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Return whether the first argv item of `command` resolves to an executable
/// file. This intentionally does not run the command.
pub fn command_executable_available(command: Option<&str>) -> bool {
    let argv = command_string_to_argv(command);
    let Some(executable) = argv.first() else {
        return false;
    };
    let executable = executable.trim();
    if executable.is_empty() {
        return false;
    }
    let looks_like_path = Path::new(executable).is_absolute()
        || executable.contains('/')
        || executable.contains('\\');
    if looks_like_path {
        let candidate = PathBuf::from(expand_user(executable));
        return _executable_file_available(&candidate);
    }
    executable_which(executable).is_some_and(|resolved| _executable_file_available(&resolved))
}

fn resolve_executable_path(exe: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(exe) {
        let text = resolved.to_string_lossy().into_owned();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
        return resolved;
    }
    if exe.is_absolute() {
        exe.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| exe.to_path_buf(), |cwd| cwd.join(exe))
    }
}

/// Engine command for a bundled application executable, mirroring the Python
/// `sys.frozen` branch: the running app binary itself forwards arguments to
/// gallery-dl via [`GDL_ENGINE_FLAG`]. In Rust there is no frozen flag, so the
/// bundled executable is identified by its `gdlscrape` basename.
fn engine_command_for_executable(exe: &Path) -> Option<String> {
    if _gdl_basename(&exe.to_string_lossy()) != "gdlscrape" {
        return None;
    }
    let resolved = resolve_executable_path(exe);
    Some(format!(
        "{} {}",
        quote_arg_for_preview(&resolved.to_string_lossy()),
        GDL_ENGINE_FLAG
    ))
}

fn probe_gallery_dl_module(python: &Path) -> bool {
    let spawned = Command::new(python)
        .args(["-m", "gallery_dl", "--version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Locate a usable gallery-dl command: the bundled application engine, a
/// `gallery-dl` executable on `PATH`, or a Python interpreter whose
/// `gallery_dl` module answers `--version` within eight seconds.
pub fn find_gallery_dl() -> Option<String> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(command) = engine_command_for_executable(&exe)
    {
        return Some(command);
    }
    find_gallery_dl_external()
}

/// Find gallery-dl without ever selecting this application's bundled wrapper.
/// Checks PATH first, then the Python module fallback.
pub fn find_gallery_dl_external() -> Option<String> {
    if let Some(exe) = find_gallery_dl_on_path() {
        return Some(quote_arg_for_preview(&exe));
    }
    for launcher in ["python", "python3", "py"] {
        if let Some(python) = executable_which(launcher)
            && probe_gallery_dl_module(&python)
        {
            return Some(format!(
                "{} -m gallery_dl",
                quote_arg_for_preview(&python.to_string_lossy())
            ));
        }
    }
    None
}

/// Locate a standalone `gallery-dl` executable on `PATH` only,
/// mirroring the non-frozen branch of Python's `find_gallery_dl`
/// (`shutil.which("gallery-dl") or shutil.which("gallery-dl.exe")`).
/// The `--screen` parity captures use this so command-preview text
/// matches the Python reference environment instead of showing the
/// bundled Rust engine command (`GdlScrape.exe --gallery-dl`).
pub fn find_gallery_dl_on_path() -> Option<String> {
    executable_which("gallery-dl")
        .or_else(|| executable_which("gallery-dl.exe"))
        .map(|exe| exe.to_string_lossy().into_owned())
}

/// Expand argparse short-option clusters (for example `-vqdfolder`) while
/// preserving option values and everything after `--`.
pub fn expand_gallery_dl_short_options(tokens: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    let mut remaining = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        if remaining > 0 {
            result.push(token.clone());
            remaining -= 1;
            continue;
        }
        if token == "--" {
            result.extend(tokens[index..].iter().cloned());
            break;
        }
        let mut pieces = vec![token.clone()];
        let token_chars: Vec<char> = token.chars().collect();
        if token.starts_with('-') && !token.starts_with("--") && token_chars.len() > 2 {
            let mut candidate: Vec<String> = Vec::new();
            for (offset, ch) in token_chars.iter().enumerate().skip(1) {
                let flag = format!("-{ch}");
                if GALLERY_DL_SHORT_ZERO_VALUE_CHARS.contains(*ch) {
                    candidate.push(flag);
                } else if gallery_dl_option_value_count(&flag) > 0 {
                    let attached: String = token_chars[offset..].iter().collect();
                    candidate.push(format!("-{attached}"));
                    break;
                } else {
                    candidate.clear();
                    break;
                }
            }
            if !candidate.is_empty() {
                pieces = candidate;
            }
        }
        let Some(last) = pieces.last() else {
            continue;
        };
        let last = last.clone();
        result.extend(pieces.iter().cloned());
        let (flag, has_separator) = split_equals(&last);
        if is_variadic_flag(flag) && !has_separator {
            result.extend(tokens[index + 1..].iter().cloned());
            break;
        }
        if !has_separator {
            remaining = gallery_dl_option_value_count(flag);
            if remaining == 0
                && last.starts_with('-')
                && !last.starts_with("--")
                && char_len(&last) > 2
            {
                let first_two: String = last.chars().take(2).collect();
                remaining = gallery_dl_option_value_count(&first_two).saturating_sub(1);
            }
        }
    }
    result
}

/// Place generated arguments before gallery-dl's positional `--` boundary.
pub fn insert_gallery_dl_arguments(base: &[String], arguments: &[String]) -> Vec<String> {
    if is_gallery_dl_invocation(base)
        && let Some(boundary) = base.iter().position(|token| token == "--")
    {
        let mut result = base[..boundary].to_vec();
        result.extend(arguments.iter().cloned());
        result.extend(base[boundary..].iter().cloned());
        return result;
    }
    let mut result = base.to_vec();
    result.extend(arguments.iter().cloned());
    result
}

fn clean_destination_value(value: &str) -> String {
    if matches!(value, "." | "..")
        || value.ends_with("\\.")
        || value.ends_with("\\..")
        || value.ends_with("/.")
        || value.ends_with("/..")
    {
        return value.to_owned();
    }
    value.trim_end_matches([' ', '.']).to_owned()
}

/// Normalize unusable trailing spaces/dots in Windows destination values.
/// Short clusters are expanded first on every platform; the trailing
/// cleanup itself only happens on Windows.
pub fn normalize_destination_argv(tokens: &[String]) -> Vec<String> {
    let mut normalized = expand_gallery_dl_short_options(tokens);
    if !cfg!(windows) {
        return normalized;
    }
    normalize_destination_windows(&mut normalized);
    normalized
}

fn normalize_destination_windows(normalized: &mut [String]) {
    let mut index = 0_usize;
    'outer: while index < normalized.len() {
        let token = normalized[index].clone();
        if token == "--" {
            break;
        }
        if ["-d", "--destination", "-D", "--directory"].contains(&token.as_str()) {
            if index + 1 < normalized.len() {
                let cleaned = clean_destination_value(&normalized[index + 1].clone());
                normalized[index + 1] = cleaned;
            }
            index += 2;
            continue;
        }
        let mut matched_prefix = false;
        for prefix in ["--destination=", "--directory=", "-d=", "-D="] {
            if let Some(value) = token.strip_prefix(prefix) {
                let cleaned = clean_destination_value(value);
                normalized[index] = format!("{prefix}{cleaned}");
                matched_prefix = true;
                break;
            }
        }
        if !matched_prefix {
            if (token.starts_with("-d") || token.starts_with("-D"))
                && char_len(&token) > 2
                && !token.starts_with("--")
            {
                let cleaned = clean_destination_value(token.get(2..).unwrap_or(""));
                normalized[index] = format!("{}{cleaned}", &token[..2]);
            } else if token.starts_with('-') && token != "-" {
                let (flag, has_equals) = split_equals(&token);
                if is_variadic_flag(flag) && !has_equals {
                    // argparse consumes every token up to `--` as a value;
                    // none of them can be a destination option.
                    break 'outer;
                }
                let value_count = gallery_dl_option_value_count(flag);
                if value_count > 0 && !has_equals {
                    let attached_short = flag.starts_with('-')
                        && !flag.starts_with("--")
                        && char_len(flag) == 2
                        && char_len(&token) > 2;
                    index += if attached_short {
                        value_count - 1
                    } else {
                        value_count
                    };
                }
            }
        }
        index += 1;
    }
}

/// Return a stable, execution-oriented identity for duplicate detection.
/// The executable prefix is removed (a plain URL and `gallery-dl URL` are the
/// same job); tag and notes are appended so items differing only in queue
/// metadata are never treated as duplicates.
pub fn normalized_job_argv(job: &DownloadJob) -> Vec<String> {
    let mut tokens = normalize_destination_argv(&split_command(&job.raw));
    if is_gallery_dl_invocation(&tokens) {
        tokens = strip_gallery_dl_invocation(&tokens);
    }
    let mut identity = if tokens.is_empty() {
        vec![job.raw.trim().to_owned()]
    } else {
        tokens
    };
    identity.push(format!("\0tag={}", job.tag));
    identity.push(format!("\0notes={}", job.notes));
    identity
}

/// Quote one argument for display/export command strings. Preview only: the
/// real subprocess call always receives the argv list itself. Windows uses
/// `subprocess.list2cmdline` rules, other platforms use `shlex.quote`.
pub fn quote_arg_for_preview(part: &str) -> String {
    #[cfg(windows)]
    {
        if part.is_empty() {
            return "\"\"".to_owned();
        }
        let need_quote = part.contains(' ') || part.contains('\t');
        let mut out = String::new();
        let mut backslashes = 0_usize;
        if need_quote {
            out.push('"');
        }
        for c in part.chars() {
            if c == '\\' {
                backslashes += 1;
            } else if c == '"' {
                out.push_str(&"\\".repeat(backslashes * 2));
                backslashes = 0;
                out.push_str("\\\"");
            } else {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
        out.push_str(&"\\".repeat(backslashes));
        if need_quote {
            out.push_str(&"\\".repeat(backslashes));
            out.push('"');
        }
        out
    }
    #[cfg(not(windows))]
    {
        if part.is_empty() {
            return "''".to_owned();
        }
        let safe = part.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        });
        if safe {
            part.to_owned()
        } else {
            format!("'{}'", part.replace('\'', "'\"'\"'"))
        }
    }
}

/// Whether none of `args` uses any of the named options. Short clusters are
/// expanded first, option values are skipped using gallery-dl arities, and
/// scanning stops at `--`.
pub fn ensure_no_option(args: &[String], names: &[&str]) -> bool {
    let args = expand_gallery_dl_short_options(args);
    let mut i = 0_usize;
    while i < args.len() {
        let arg = args[i].clone();
        if arg == "--" {
            break;
        }
        for name in names {
            if arg == *name
                || arg
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('='))
            {
                return false;
            }
            // argparse accepts attached values for one-letter options
            // (-R5, -cFILE, -dDIR). Treat those as explicit overrides too.
            if name.starts_with('-')
                && !name.starts_with("--")
                && char_len(name) == 2
                && arg.starts_with(name)
                && char_len(&arg) > 2
            {
                return false;
            }
        }
        if arg.starts_with('-') && arg != "-" {
            let (flag, has_equals) = split_equals(&arg);
            let value_count = gallery_dl_option_value_count(flag);
            if value_count > 0 && !has_equals {
                let attached_short = flag.starts_with('-')
                    && !flag.starts_with("--")
                    && char_len(flag) == 2
                    && char_len(&arg) > 2;
                i += if attached_short {
                    value_count - 1
                } else {
                    value_count
                };
            }
        }
        i += 1;
    }
    true
}

/// Basename used for invocation matching: wrapping quotes removed, both
/// separators treated alike, lowercased, and a trailing `.exe` dropped.
pub fn _gdl_basename(token: &str) -> String {
    let stripped = _strip_wrapping_quotes(token);
    let replaced = stripped.replace('\\', "/");
    let name = replaced
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    name.strip_suffix(".exe")
        .map_or(name.clone(), str::to_owned)
}

/// Rust-style alias for [`_gdl_basename`].
#[doc(hidden)]
pub fn gdl_basename(token: &str) -> String {
    _gdl_basename(token)
}

/// Recognize normal Python launchers (`py`, `python`, `pythonw`, `python3`,
/// `python3.11`, ...) without accepting arbitrary programs.
pub fn _is_python_launcher(token: &str) -> bool {
    let name = _gdl_basename(token);
    if name == "py" {
        return true;
    }
    let Some(rest) = name.strip_prefix("python") else {
        return false;
    };
    let rest = rest.strip_prefix('w').unwrap_or(rest);
    if rest.is_empty() {
        return true;
    }
    // Remainder must be `\d+(\.\d+)?` in full.
    let mut parts = rest.splitn(2, '.');
    let major = parts.next().unwrap_or("");
    if major.is_empty() || !major.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(minor) => !minor.is_empty() && minor.chars().all(|c| c.is_ascii_digit()),
    }
}

/// Rust-style alias for [`_is_python_launcher`].
#[doc(hidden)]
pub fn is_python_launcher(token: &str) -> bool {
    _is_python_launcher(token)
}

fn engine_exe_matches(first: &str) -> bool {
    // Python: `(sys.frozen and first == basename(sys.executable))`. The Rust
    // equivalent compares against the current executable's basename.
    std::env::current_exe().is_ok_and(|exe| {
        let exe_name = _gdl_basename(&exe.to_string_lossy());
        !exe_name.is_empty() && exe_name == first
    })
}

fn has_engine_flag(tokens: &[String], first: &str) -> bool {
    tokens.get(1).is_some_and(|value| value == GDL_ENGINE_FLAG)
        && (first == "gdlscrape" || engine_exe_matches(first))
}

fn is_python_module_invocation(tokens: &[String]) -> bool {
    tokens.len() >= 3
        && _is_python_launcher(&tokens[0])
        && tokens[1] == "-m"
        && tokens[2].replace('-', "_") == "gallery_dl"
}

/// Whether `tokens` start a gallery-dl invocation: `gallery-dl ...`, the
/// bundled engine (`<app> --gallery-dl ...`), or `python -m gallery_dl ...`.
pub fn is_gallery_dl_invocation(tokens: &[String]) -> bool {
    let Some(first_token) = tokens.first() else {
        return false;
    };
    let first = _gdl_basename(first_token);
    if first == "gallery-dl" {
        return true;
    }
    if tokens.len() >= 2 && has_engine_flag(tokens, &first) {
        return true;
    }
    is_python_module_invocation(tokens)
}

/// Remove a gallery-dl executable/launcher prefix from `tokens`, returning a
/// clone of the input when it is not a gallery-dl invocation.
pub fn strip_gallery_dl_invocation(tokens: &[String]) -> Vec<String> {
    let Some(first_token) = tokens.first() else {
        return Vec::new();
    };
    let first = _gdl_basename(first_token);
    if first == "gallery-dl" {
        return tokens.get(1..).unwrap_or(&[]).to_vec();
    }
    if tokens.len() >= 2 && has_engine_flag(tokens, &first) {
        return tokens.get(2..).unwrap_or(&[]).to_vec();
    }
    if is_python_module_invocation(tokens) {
        return tokens.get(3..).unwrap_or(&[]).to_vec();
    }
    tokens.to_vec()
}

fn find_http_url(token: &str) -> Option<String> {
    // Equivalent to searching for the regex `https?://\S+` (case-sensitive).
    for (index, _) in token.match_indices("http") {
        let rest = &token[index..];
        let Some(after_scheme) = rest
            .strip_prefix("https://")
            .or_else(|| rest.strip_prefix("http://"))
        else {
            continue;
        };
        let end = after_scheme
            .find(char::is_whitespace)
            .unwrap_or(after_scheme.len());
        if end == 0 {
            continue;
        }
        let scheme_len = rest.len() - after_scheme.len();
        return Some(token[index..index + scheme_len + end].to_owned());
    }
    None
}

/// Extract the first positional HTTP(S) URL from `tokens`, skipping option
/// values (including `--exec` commands and variadic `--list-extractors`
/// values). Returns `fallback` when no URL is found.
pub fn _extract_url_from_tokens(tokens: &[String], fallback: &str) -> String {
    let tokens = expand_gallery_dl_short_options(tokens);
    let mut values_remaining = 0_usize;
    let mut variadic_values = false;
    let mut positional_only = false;
    for token in &tokens {
        if variadic_values {
            if token == "--" {
                variadic_values = false;
                positional_only = true;
            }
            continue;
        }
        if values_remaining > 0 {
            values_remaining -= 1;
            continue;
        }
        if !positional_only && token == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && token.starts_with('-') && token != "-" {
            let (flag, has_equals) = split_equals(token);
            if is_variadic_flag(flag) && !has_equals {
                variadic_values = true;
                continue;
            }
            let count = gallery_dl_option_value_count(flag);
            if count > 0 && !has_equals {
                // One-letter options accept attached values (-dPATH, -R5,
                // -NFORMAT); the current token already contains the first.
                let attached_short = flag.starts_with('-')
                    && !flag.starts_with("--")
                    && char_len(flag) == 2
                    && char_len(token) > 2;
                values_remaining = if attached_short { count - 1 } else { count };
            }
            continue;
        }
        if let Some(url) = find_http_url(token) {
            return url;
        }
    }
    fallback.to_owned()
}

/// Rust-style alias for [`_extract_url_from_tokens`].
#[doc(hidden)]
pub fn extract_url_from_tokens(tokens: &[String], fallback: &str) -> String {
    _extract_url_from_tokens(tokens, fallback)
}

/// Whether an invocation has a positional or input-file source. Destination
/// -only templates therefore return `false`, and `--list-extractors` always
/// returns `false` because it never reaches the downloader.
pub fn _gallery_dl_command_has_source(tokens: &[String]) -> bool {
    const INPUT_FILE_FLAGS: &[&str] = &[
        "-i",
        "--input-file",
        "-I",
        "--input-file-comment",
        "-x",
        "--input-file-delete",
    ];
    let expanded = expand_gallery_dl_short_options(&strip_gallery_dl_invocation(tokens));
    let mut values_remaining = 0_usize;
    let mut value_option = String::new();
    let mut positional_only = false;
    let mut has_source = false;
    for token in &expanded {
        if values_remaining > 0 {
            if INPUT_FILE_FLAGS.contains(&value_option.as_str()) && !token.is_empty() {
                has_source = true;
            }
            values_remaining -= 1;
            if values_remaining == 0 {
                value_option.clear();
            }
            continue;
        }
        if !positional_only && token == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && token.starts_with('-') && token != "-" {
            let (flag, has_separator) = split_equals(token);
            let attached = if has_separator {
                token.split_once('=').map_or("", |(_, value)| value)
            } else {
                ""
            };
            // gallery-dl handles this as an informational top-level mode and
            // never reaches its URL downloader, even if a URL/input file
            // also appears elsewhere in argv.
            if is_variadic_flag(flag) {
                return false;
            }
            if INPUT_FILE_FLAGS.contains(&flag) && has_separator {
                if !attached.is_empty() {
                    has_source = true;
                }
                // An explicitly empty input-file value is invalid, but a
                // later positional source can still make the invocation a
                // runnable job. Keep scanning.
                continue;
            }
            let attached_input_flag = ["-i", "-I", "-x"]
                .iter()
                .find(|candidate| {
                    token.starts_with(**candidate) && char_len(token) > char_len(candidate)
                })
                .is_some();
            if attached_input_flag {
                has_source = true;
                continue;
            }
            let count = gallery_dl_option_value_count(flag);
            if count > 0 && !has_separator {
                let attached_short = flag.starts_with('-')
                    && !flag.starts_with("--")
                    && char_len(flag) == 2
                    && char_len(token) > 2;
                values_remaining = if attached_short { count - 1 } else { count };
                value_option = if values_remaining > 0 {
                    flag.to_owned()
                } else {
                    String::new()
                };
            }
            continue;
        }
        has_source = true;
    }
    has_source
}

/// Rust-style alias for [`_gallery_dl_command_has_source`].
#[doc(hidden)]
pub fn gallery_dl_command_has_source(tokens: &[String]) -> bool {
    _gallery_dl_command_has_source(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DownloadJob;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn s(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|token| (*token).to_owned()).collect()
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gdlscrape-command-test-{}-{label}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn option_value_counts_match_python_table() {
        assert_eq!(GALLERY_DL_SHORT_ZERO_VALUE_CHARS, "46EGJKSUghjqsvw");
        assert_eq!(GALLERY_DL_VARIADIC_VALUE_FLAGS, &["--list-extractors"]);
        assert_eq!(gallery_dl_option_value_count("-d"), 1);
        assert_eq!(gallery_dl_option_value_count("--destination"), 1);
        assert_eq!(gallery_dl_option_value_count("--print-to-file"), 2);
        assert_eq!(gallery_dl_option_value_count("--Print-to-file"), 2);
        assert_eq!(gallery_dl_option_value_count("--list-extractors"), 1);
        assert_eq!(gallery_dl_option_value_count("-R"), 1);
        assert_eq!(gallery_dl_option_value_count("-C"), 1);
        assert_eq!(gallery_dl_option_value_count("--no-such-option"), 0);
    }

    #[test]
    fn strip_wrapping_quotes_cases() {
        assert_eq!(_strip_wrapping_quotes("\"abc\""), "abc");
        assert_eq!(_strip_wrapping_quotes("'abc'"), "abc");
        assert_eq!(_strip_wrapping_quotes("  \"a b\"  "), "a b");
        assert_eq!(_strip_wrapping_quotes("\"abc'"), "\"abc'");
        assert_eq!(_strip_wrapping_quotes("\""), "\"");
        assert_eq!(_strip_wrapping_quotes("\"\""), "");
        assert_eq!(_strip_wrapping_quotes("abc"), "abc");
        assert_eq!(_strip_wrapping_quotes(""), "");
    }

    #[test]
    fn windows_cmdline_parser_cases() {
        // --option="a b" in a non-first argument.
        assert_eq!(
            _windows_cmdline_to_argv("gallery-dl --option=\"a b\" https://x"),
            s(&["gallery-dl", "--option=a b", "https://x"])
        );
        // Quoted first argument (program path with spaces).
        assert_eq!(
            _windows_cmdline_to_argv(r#""C:\Program Files\app.exe" -m gallery_dl"#),
            s(&[r"C:\Program Files\app.exe", "-m", "gallery_dl"])
        );
        // Unquoted first argument is literal up to the first separator.
        assert_eq!(
            _windows_cmdline_to_argv(r#"--option="a b" url"#),
            s(&["--option=\"a", "b url"])
        );
        // Quoted segment may be embedded mid-argument after the first one.
        assert_eq!(
            _windows_cmdline_to_argv(r#"first "a b"c d"#),
            s(&["first", "a bc", "d"])
        );
        // "" at the start of an argument produces an empty argument, and
        // ""a continues the same argument.
        assert_eq!(
            _windows_cmdline_to_argv(r#"first "" a"#),
            s(&["first", "", "a"])
        );
        assert_eq!(
            _windows_cmdline_to_argv(r#"first ""a b"#),
            s(&["first", "a", "b"])
        );
        // Doubled quote inside a quoted argument: one literal quote, then
        // quoted mode is left (CommandLineToArgvW behavior).
        assert_eq!(
            _windows_cmdline_to_argv(r#"first "a""b" c"#),
            s(&["first", "a\"b c"])
        );
        // Backslash runs before a closing quote are halved.
        assert_eq!(
            _windows_cmdline_to_argv(r#"first "C:\My Dir\\" url"#),
            s(&["first", r"C:\My Dir\", "url"])
        );
        // Backslashes not before a quote are literal.
        assert_eq!(
            _windows_cmdline_to_argv(r"first a\b\c d"),
            s(&["first", r"a\b\c", "d"])
        );
        // Tab is a separator outside quotes.
        assert_eq!(
            _windows_cmdline_to_argv("first\ta\t b"),
            s(&["first", "a", "b"])
        );
        assert!(_windows_cmdline_to_argv("").is_empty());
    }

    #[test]
    fn split_command_double_quotes_on_both_platforms() {
        assert_eq!(
            split_command("gallery-dl -d \"My Dir\" https://x"),
            s(&["gallery-dl", "-d", "My Dir", "https://x"])
        );
        assert!(split_command("").is_empty());
        assert!(split_command("   \t ").is_empty());
        assert_eq!(split_command("  a  b\tc "), s(&["a", "b", "c"]));
    }

    #[cfg(windows)]
    #[test]
    fn split_command_windows_single_quotes_are_literal() {
        assert_eq!(
            split_command("gallery-dl -d 'My Dir' https://x"),
            s(&["gallery-dl", "-d", "'My", "Dir'", "https://x"])
        );
        assert_eq!(split_command(r"a\ b"), s(&[r"a\", "b"]));
        assert_eq!(
            split_command(r#""C:\Program Files\app.exe" -m gallery_dl"#),
            s(&[r"C:\Program Files\app.exe", "-m", "gallery_dl"])
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn split_command_posix_rules() {
        assert_eq!(
            split_command("gallery-dl -d 'My Dir' https://x"),
            s(&["gallery-dl", "-d", "My Dir", "https://x"])
        );
        // Backslash escapes the next character outside quotes.
        assert_eq!(split_command(r"a\ b c"), s(&["a b", "c"]));
        assert_eq!(split_command(r"a\b c"), s(&["ab", "c"]));
        // Backslash inside double quotes is literal except before " or \.
        assert_eq!(split_command(r#""a\nb" c"#), s(&[r"a\nb", "c"]));
        assert_eq!(split_command(r#""a\"b" c"#), s(&["a\"b", "c"]));
        assert_eq!(split_command(r#""a\\b" c"#), s(&[r"a\b", "c"]));
        // Adjacent quoted/unquoted segments glue together.
        assert_eq!(split_command("a\"b c\"d e"), s(&["ab cd", "e"]));
        assert_eq!(split_command("'' x"), s(&["", "x"]));
        // Unterminated quote / trailing escape fall back to whitespace split.
        assert_eq!(split_command("\"unterminated"), s(&["\"unterminated"]));
        assert_eq!(split_command("a\\"), s(&[r"a\"]));
    }

    #[cfg(windows)]
    #[test]
    fn quote_arg_for_preview_windows_matches_list2cmdline() {
        assert_eq!(quote_arg_for_preview("simple"), "simple");
        assert_eq!(quote_arg_for_preview(""), "\"\"");
        assert_eq!(quote_arg_for_preview("a b"), "\"a b\"");
        assert_eq!(quote_arg_for_preview("a\tb"), "\"a\tb\"");
        // A quote alone does not force wrapping; it is escaped.
        assert_eq!(quote_arg_for_preview("a\"b"), "a\\\"b");
        assert_eq!(quote_arg_for_preview(r"C:\path\"), r"C:\path\");
        assert_eq!(quote_arg_for_preview(r"C:\My Dir\"), r#""C:\My Dir\\""#);
        assert_eq!(
            quote_arg_for_preview("say \"hi there\""),
            "\"say \\\"hi there\\\"\""
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn quote_arg_for_preview_posix_matches_shlex_quote() {
        assert_eq!(quote_arg_for_preview("simple"), "simple");
        assert_eq!(quote_arg_for_preview(""), "''");
        assert_eq!(
            quote_arg_for_preview("https://example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(quote_arg_for_preview("--retries"), "--retries");
        assert_eq!(quote_arg_for_preview("a b"), "'a b'");
        assert_eq!(quote_arg_for_preview("a'b"), "'a'\"'\"'b'");
        assert_eq!(quote_arg_for_preview("a\"b"), "'a\"b'");
        assert_eq!(quote_arg_for_preview(r"a\b"), r"'a\b'");
        assert_eq!(
            quote_arg_for_preview("https://example.com/?a=b&c=d"),
            "'https://example.com/?a=b&c=d'"
        );
        assert_eq!(quote_arg_for_preview("$HOME"), "'$HOME'");
    }

    #[test]
    fn preview_quotes_round_trip_through_split_command() {
        let command = format!(
            "gallery-dl {} {}",
            quote_arg_for_preview("D:/Tagged Output"),
            quote_arg_for_preview("https://example.com/a b")
        );
        assert_eq!(
            split_command(&command),
            s(&["gallery-dl", "D:/Tagged Output", "https://example.com/a b"])
        );
    }

    #[test]
    fn append_extra_args_to_command_cases() {
        // No extra args: the command is returned unchanged.
        assert_eq!(
            append_extra_args_to_command("gallery-dl https://x ", ""),
            "gallery-dl https://x "
        );
        assert_eq!(
            append_extra_args_to_command("gallery-dl https://x", "   "),
            "gallery-dl https://x"
        );
        // Plain append.
        let appended = append_extra_args_to_command("gallery-dl https://x", "--retries 7");
        assert_eq!(
            split_command(&appended),
            s(&["gallery-dl", "https://x", "--retries", "7"])
        );
        // Inserted before the positional boundary (test_audit_round4).
        let bounded = append_extra_args_to_command(
            "gallery-dl -- \"https://example.com/a b\"",
            "--retries 7",
        );
        assert_eq!(
            split_command(&bounded),
            s(&[
                "gallery-dl",
                "--retries",
                "7",
                "--",
                "https://example.com/a b"
            ])
        );
        // A boundary-looking option value is not a boundary.
        let valued = append_extra_args_to_command(
            "gallery-dl --filename=-- https://example.com/a",
            "--retries 7",
        );
        let tokens = split_command(&valued);
        assert!(tokens.contains(&"--filename=--".to_owned()));
        assert_eq!(tokens.last().map(String::as_str), Some("7"));
        assert!(!tokens.contains(&"--".to_owned()));
        // Empty command keeps the Python leading-space result, still splitable.
        let from_empty = append_extra_args_to_command("", "--simulate");
        assert_eq!(split_command(&from_empty), s(&["--simulate"]));
    }

    #[test]
    fn append_extra_args_to_database_text_preserves_metadata() {
        // Ported from tests/test_core.py.
        let source = "# Project\n#@notes keep this\nhttps://example.com/a\n\nhttps://example.com/b";
        let updated = append_extra_args_to_database_text(source, "--simulate");
        assert!(updated.starts_with("# Project\n#@notes keep this\n"));
        assert!(!updated.lines().next().unwrap_or("").contains("--simulate"));
        assert_eq!(updated.matches("--simulate").count(), 2);
        let lines: Vec<&str> = updated.split('\n').collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3], "");
        // CRLF input is rejoined with \n.
        let crlf =
            append_extra_args_to_database_text("# tag\r\nhttps://example.com/a\r\n", "--simulate");
        assert_eq!(crlf, "# tag\nhttps://example.com/a --simulate");
        // Empty extra leaves every line untouched.
        assert_eq!(append_extra_args_to_database_text(source, ""), source);
    }

    #[test]
    fn command_with_destination_preserves_shorthand_args() {
        // Ported from tests/test_core.py.
        let job = DownloadJob::new(
            "https://example.com/a --range 2-8 --simulate",
            false,
            "https://example.com/a",
        );
        let command = command_with_destination(&job, "D:/Tagged Output");
        let argv = split_command(&command);
        assert_eq!(
            &argv[..3],
            s(&["gallery-dl", "-d", "D:/Tagged Output"]).as_slice()
        );
        assert!(argv.contains(&"--range".to_owned()));
        assert!(argv.contains(&"2-8".to_owned()));
        assert!(argv.contains(&"--simulate".to_owned()));
    }

    #[test]
    fn command_with_destination_strips_command_prefixes() {
        let job = DownloadJob::new(
            "gallery-dl --simulate https://example.com/a",
            true,
            "https://example.com/a",
        );
        assert_eq!(
            split_command(&command_with_destination(&job, "out")),
            s(&[
                "gallery-dl",
                "-d",
                "out",
                "--simulate",
                "https://example.com/a"
            ])
        );
        let launcher = DownloadJob::new(
            "python -m gallery_dl https://example.com/a",
            true,
            "https://example.com/a",
        );
        assert_eq!(
            split_command(&command_with_destination(&launcher, "out")),
            s(&["gallery-dl", "-d", "out", "https://example.com/a"])
        );
    }

    #[test]
    fn basename_and_python_launcher_cases() {
        assert_eq!(_gdl_basename(r"C:\Tools\Python313.EXE"), "python313");
        assert_eq!(_gdl_basename("\"gallery-dl.exe\""), "gallery-dl");
        assert_eq!(_gdl_basename("/usr/bin/py"), "py");
        assert_eq!(_gdl_basename("a/b/.exe"), "");
        assert_eq!(_gdl_basename(""), "");
        assert_eq!(_gdl_basename("Gallery-DL"), "gallery-dl");

        for launcher in [
            "py",
            "python",
            "pythonw",
            "python3",
            "python3.11",
            "pythonw3.10",
        ] {
            assert!(_is_python_launcher(launcher), "{launcher}");
        }
        assert!(_is_python_launcher(r"C:\Python312\python.exe"));
        assert!(_is_python_launcher("/usr/bin/python3.11"));
        for not_launcher in [
            "pypy",
            "pythonx",
            "python3.",
            "python3.11.2",
            "python-3.11",
            "",
        ] {
            assert!(!_is_python_launcher(not_launcher), "{not_launcher}");
        }
    }

    #[test]
    fn recognizes_and_strips_gallery_dl_invocations() {
        assert!(!is_gallery_dl_invocation(&[]));
        assert_eq!(strip_gallery_dl_invocation(&[]), Vec::<String>::new());

        let direct = s(&["gallery-dl", "-d", "out", "https://x"]);
        assert!(is_gallery_dl_invocation(&direct));
        assert_eq!(
            strip_gallery_dl_invocation(&direct),
            s(&["-d", "out", "https://x"])
        );

        let exe = s(&[r"C:\bin\gallery-dl.exe", "https://x"]);
        assert!(is_gallery_dl_invocation(&exe));
        assert_eq!(strip_gallery_dl_invocation(&exe), s(&["https://x"]));

        let quoted = vec!["\"gallery-dl\"".to_owned(), "https://x".to_owned()];
        assert!(is_gallery_dl_invocation(&quoted));

        for launcher in ["python", "python3", "py", "/usr/bin/python3.11"] {
            let tokens = s(&[launcher, "-m", "gallery_dl", "https://x"]);
            assert!(is_gallery_dl_invocation(&tokens), "{launcher}");
            assert_eq!(strip_gallery_dl_invocation(&tokens), s(&["https://x"]));
        }
        let dashed_module = s(&["python", "-m", "gallery-dl", "https://x"]);
        assert!(is_gallery_dl_invocation(&dashed_module));

        // Bundled engine form.
        let engine = s(&["GdlScrape.exe", "--gallery-dl", "--version"]);
        assert!(is_gallery_dl_invocation(&engine));
        assert_eq!(strip_gallery_dl_invocation(&engine), s(&["--version"]));

        // Non-matching forms stay untouched.
        for tokens in [
            s(&["python", "-m", "other_module", "https://x"]),
            s(&["python", "gallery_dl", "https://x"]),
            s(&["gallery-dlx", "https://x"]),
            s(&["my-gallery-dl", "https://x"]),
            s(&["SomeOtherApp.exe", "--gallery-dl", "https://x"]),
            s(&["https://example.com/a"]),
        ] {
            assert!(!is_gallery_dl_invocation(&tokens), "{tokens:?}");
            assert_eq!(strip_gallery_dl_invocation(&tokens), tokens);
        }
    }

    #[test]
    fn expand_short_option_clusters() {
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-vq"])),
            s(&["-v", "-q"])
        );
        // Trailing value-taking flag consumes the next token.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-vqd", "folder", "https://x"])),
            s(&["-v", "-q", "-d", "folder", "https://x"])
        );
        // Attached value stays attached to the expanded final flag.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-vqdfolder", "https://x"])),
            s(&["-v", "-q", "-dfolder", "https://x"])
        );
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-vo", "https://opt", "https://real"])),
            s(&["-v", "-o", "https://opt", "https://real"])
        );
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-R7", "https://x"])),
            s(&["-R7", "https://x"])
        );
        // Unknown cluster members leave the token untouched.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-vz", "https://x"])),
            s(&["-vz", "https://x"])
        );
        // A value slot swallows the next token without expansion.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-f", "-vd", "https://x"])),
            s(&["-f", "-vd", "https://x"])
        );
        // Everything after -- is verbatim.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["--", "-vd"])),
            s(&["--", "-vd"])
        );
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["-v", "--", "-qd"])),
            s(&["-v", "--", "-qd"])
        );
        // Variadic flag swallows the rest verbatim.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["--list-extractors", "-vq", "x"])),
            s(&["--list-extractors", "-vq", "x"])
        );
        // Equals forms and bare dash are untouched.
        assert_eq!(
            expand_gallery_dl_short_options(&s(&["--filename=--", "https://x"])),
            s(&["--filename=--", "https://x"])
        );
        assert_eq!(expand_gallery_dl_short_options(&s(&["-"])), s(&["-"]));
        assert!(expand_gallery_dl_short_options(&[]).is_empty());
    }

    #[test]
    fn insert_arguments_before_boundary() {
        assert_eq!(
            insert_gallery_dl_arguments(&s(&["gallery-dl", "--", "https://x"]), &s(&["--version"])),
            s(&["gallery-dl", "--version", "--", "https://x"])
        );
        assert_eq!(
            insert_gallery_dl_arguments(
                &s(&["python", "-m", "gallery_dl", "--", "https://x"]),
                &s(&["--version"])
            ),
            s(&["python", "-m", "gallery_dl", "--version", "--", "https://x"])
        );
        assert_eq!(
            insert_gallery_dl_arguments(&s(&["gallery-dl", "https://x"]), &s(&["--version"])),
            s(&["gallery-dl", "https://x", "--version"])
        );
        // Not an invocation: a `--` token does not trigger insertion.
        assert_eq!(
            insert_gallery_dl_arguments(&s(&["https://x", "--", "y"]), &s(&["--version"])),
            s(&["https://x", "--", "y", "--version"])
        );
    }

    #[test]
    fn normalize_destination_expands_clusters_everywhere() {
        assert_eq!(
            normalize_destination_argv(&s(&["-vqdfolder", "https://x"])),
            s(&["-v", "-q", "-dfolder", "https://x"])
        );
        assert_eq!(
            normalize_destination_argv(&s(&["--", "-vd"])),
            s(&["--", "-vd"])
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalize_destination_cleans_trailing_dots_and_spaces() {
        // Ported from tests/test_audit_round6.py.
        assert_eq!(
            normalize_destination_argv(&s(&["-vqdfixture-folder...", "https://example.com/a"])),
            s(&["-v", "-q", "-dfixture-folder", "https://example.com/a"])
        );
        assert_eq!(
            normalize_destination_argv(&s(&["-d", "folder... ", "https://x"])),
            s(&["-d", "folder", "https://x"])
        );
        assert_eq!(
            normalize_destination_argv(&s(&["--destination=folder. ", "https://x"])),
            s(&["--destination=folder", "https://x"])
        );
        assert_eq!(
            normalize_destination_argv(&s(&["-D", "exact..", "https://x"])),
            s(&["-D", "exact", "https://x"])
        );
        // "." / ".." components are preserved verbatim.
        assert_eq!(
            normalize_destination_argv(&s(&["-d", "..", "https://x"])),
            s(&["-d", "..", "https://x"])
        );
        assert_eq!(
            normalize_destination_argv(&s(&["-d", r"a\..", "https://x"])),
            s(&["-d", r"a\..", "https://x"])
        );
        // Nothing after -- is cleaned.
        assert_eq!(
            normalize_destination_argv(&s(&["--", "-d", "folder..."])),
            s(&["--", "-d", "folder..."])
        );
        // The -d token consumed as --filename's value is not cleaned.
        assert_eq!(
            normalize_destination_argv(&s(&["--filename", "-dfolder...", "https://x"])),
            s(&["--filename", "-dfolder...", "https://x"])
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn normalize_destination_keeps_trailing_dots_on_posix() {
        assert_eq!(
            normalize_destination_argv(&s(&["-vqdfixture-folder...", "https://example.com/a"])),
            s(&["-v", "-q", "-dfixture-folder...", "https://example.com/a"])
        );
    }

    #[test]
    fn normalized_job_argv_identity_rules() {
        let plain = DownloadJob::new("https://example.com/a", false, "https://example.com/a");
        assert_eq!(
            normalized_job_argv(&plain),
            vec![
                "https://example.com/a".to_owned(),
                "\0tag=".to_owned(),
                "\0notes=".to_owned(),
            ]
        );
        // A plain URL and the same gallery-dl command share identity.
        let command = DownloadJob::new(
            "gallery-dl https://example.com/a",
            true,
            "https://example.com/a",
        );
        assert_eq!(normalized_job_argv(&plain), normalized_job_argv(&command));

        // Destination stays part of the identity.
        let with_dest = DownloadJob::new(
            "gallery-dl -d folder https://example.com/a",
            true,
            "https://example.com/a",
        );
        assert_eq!(
            normalized_job_argv(&with_dest),
            vec![
                "-d".to_owned(),
                "folder".to_owned(),
                "https://example.com/a".to_owned(),
                "\0tag=".to_owned(),
                "\0notes=".to_owned(),
            ]
        );

        // Tag/notes differences prevent dedup.
        let mut tagged = plain.clone();
        tagged.tag = "Project".to_owned();
        assert_ne!(normalized_job_argv(&plain), normalized_job_argv(&tagged));
        let mut noted = plain.clone();
        noted.notes = "keep".to_owned();
        assert_ne!(normalized_job_argv(&plain), normalized_job_argv(&noted));

        // Empty raw falls back to the trimmed raw text.
        let empty = DownloadJob::new("", false, "");
        assert_eq!(
            normalized_job_argv(&empty),
            vec!["".to_owned(), "\0tag=".to_owned(), "\0notes=".to_owned()]
        );
    }

    #[test]
    fn ensure_no_option_cases() {
        // Combined clusters from tests/test_audit_round6.py.
        for option in ["-vd", "-qD", "-vqd", "-qvd"] {
            let tokens = s(&[option, "fixture-folder", "https://example.com/a"]);
            assert!(!ensure_no_option(&tokens, &["-d", "-D"]), "{option}");
        }
        assert!(!ensure_no_option(
            &s(&["-R7", "https://x"]),
            &["--retries", "-R"]
        ));
        assert!(!ensure_no_option(&s(&["--retries=7"]), &["--retries"]));
        assert!(!ensure_no_option(&s(&["--retries", "7"]), &["--retries"]));
        assert!(!ensure_no_option(&s(&["-d=foo"]), &["-d"]));
        assert!(!ensure_no_option(&s(&["-dfolder"]), &["-d"]));
        // Option values are skipped, not matched.
        assert!(ensure_no_option(&s(&["-f", "-d", "https://x"]), &["-d"]));
        assert!(ensure_no_option(&s(&["-o", "-d", "https://x"]), &["-d"]));
        // Scanning stops at --.
        assert!(ensure_no_option(&s(&["--", "-d"]), &["-d"]));
        assert!(ensure_no_option(&s(&["https://x"]), &["-d"]));
        assert!(ensure_no_option(&[], &["-d"]));
    }

    #[test]
    fn extract_url_from_tokens_cases() {
        assert_eq!(
            _extract_url_from_tokens(
                &s(&["gallery-dl", "-d", "folder", "https://example.com/a"]),
                "fallback"
            ),
            "https://example.com/a"
        );
        // Option values are never selected.
        assert_eq!(
            _extract_url_from_tokens(
                &s(&["-o", "https://opt.example/x", "https://real.example/y"]),
                "fallback"
            ),
            "https://real.example/y"
        );
        assert_eq!(
            _extract_url_from_tokens(
                &s(&[
                    "--exec",
                    "echo https://opt.example/x",
                    "https://real.example/y"
                ]),
                "fallback"
            ),
            "https://real.example/y"
        );
        // Combined cluster value is skipped (test_audit_round6).
        assert_eq!(
            _extract_url_from_tokens(
                &s(&[
                    "-vo",
                    "https://example.com/option-value",
                    "https://example.com/real"
                ]),
                "fallback"
            ),
            "https://example.com/real"
        );
        // Embedded URL in --flag=value is never selected.
        assert_eq!(
            _extract_url_from_tokens(
                &s(&["--unknown=https://opt.example/x", "https://real.example/y"]),
                "fallback"
            ),
            "https://real.example/y"
        );
        // Variadic values are skipped until --.
        assert_eq!(
            _extract_url_from_tokens(
                &s(&[
                    "--list-extractors",
                    "https://opt.example/x",
                    "--",
                    "https://real.example/y"
                ]),
                "fallback"
            ),
            "https://real.example/y"
        );
        // URL embedded in a larger token stops at whitespace.
        assert_eq!(
            _extract_url_from_tokens(&s(&["prefix https://example.com/a suffix"]), "fallback"),
            "https://example.com/a"
        );
        // -- makes following dash tokens positional.
        assert_eq!(
            _extract_url_from_tokens(&s(&["--", "https://example.com/a"]), "fallback"),
            "https://example.com/a"
        );
        // Fallbacks.
        assert_eq!(
            _extract_url_from_tokens(&s(&["-d", "folder"]), "fallback"),
            "fallback"
        );
        assert_eq!(
            _extract_url_from_tokens(&s(&["--", "-notaurl"]), "fallback"),
            "fallback"
        );
        // The regex is case-sensitive and needs a non-space after ://.
        assert_eq!(
            _extract_url_from_tokens(&s(&["HTTPS://example.com/a"]), "fallback"),
            "fallback"
        );
        assert_eq!(
            _extract_url_from_tokens(&s(&["http://"]), "fallback"),
            "fallback"
        );
    }

    #[test]
    fn gallery_dl_command_has_source_cases() {
        let cases: &[(&[&str], bool)] = &[
            (&["gallery-dl", "https://x"], true),
            (&["gallery-dl", "-d", "folder"], false),
            (&["gallery-dl", "-vd", "folder"], false),
            (&["gallery-dl", "-i", "urls.txt"], true),
            (&["gallery-dl", "--input-file=urls.txt"], true),
            (&["gallery-dl", "--input-file="], false),
            (&["gallery-dl", "-iurls.txt"], true),
            (&["gallery-dl", "--list-extractors", "https://x"], false),
            (&["gallery-dl", "--", "-d"], true),
            (&["gallery-dl", "-f", "-vd", "https://x"], true),
            (&["gallery-dl", "-d"], false),
            (&["gallery-dl", "-"], true),
            (&["gallery-dl", "--exec", "https://opt.example/x"], false),
            (&["python", "-m", "gallery_dl", "-d", "folder"], false),
            (&["python", "-m", "gallery_dl", "https://x"], true),
            (&["gallery-dl"], false),
            // Python parity quirk: an empty positional token is a source.
            (&["gallery-dl", ""], true),
        ];
        for (tokens, expected) in cases {
            assert_eq!(
                _gallery_dl_command_has_source(&s(tokens)),
                *expected,
                "{tokens:?}"
            );
        }
    }

    #[test]
    fn command_string_to_argv_cases() {
        assert!(command_string_to_argv(None).is_empty());
        assert!(command_string_to_argv(Some("")).is_empty());
        assert!(command_string_to_argv(Some("   ")).is_empty());
        // Quoted first token with a space (both platform parsers agree here).
        assert_eq!(
            command_string_to_argv(Some("\"a b/c d\" -m gallery_dl")),
            s(&["a b/c d", "-m", "gallery_dl"])
        );
        // A standalone existing file yields just the expanded path.
        let dir = temp_test_dir("argv");
        let file = dir.join("tool.bin");
        std::fs::write(&file, b"x").expect("write fixture file");
        let text = file.to_string_lossy().into_owned();
        assert_eq!(command_string_to_argv(Some(&text)), vec![text.clone()]);
        let quoted = format!("\"{text}\"");
        assert_eq!(command_string_to_argv(Some(&quoted)), vec![text]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn command_string_to_argv_expands_windows_env_vars() {
        let path_value = std::env::var("PATH").expect("PATH is set");
        assert_eq!(
            command_string_to_argv(Some("%PATH%")),
            vec![path_value.clone()]
        );
        // Only the executable is expanded; later tokens pass through.
        let argv = command_string_to_argv(Some("%PATH% https://example.com/%PATH%"));
        assert_eq!(argv.first().map(String::as_str), Some(path_value.as_str()));
        assert_eq!(
            argv.get(1).map(String::as_str),
            Some("https://example.com/%PATH%")
        );
        // Quoted env-var executable (test_audit_round8 shapes).
        let quoted = "\"%PATH%\" -m gallery_dl";
        let argv = command_string_to_argv(Some(quoted));
        assert_eq!(argv.first().map(String::as_str), Some(path_value.as_str()));
        assert_eq!(argv.get(1).map(String::as_str), Some("-m"));
        assert_eq!(
            command_string_to_argv(Some("$PATH")),
            vec![path_value.clone()]
        );
        assert_eq!(command_string_to_argv(Some("${PATH}")), vec![path_value]);
    }

    #[cfg(windows)]
    #[test]
    fn expands_named_windows_user_home() {
        let profile = home_dir().expect("profile");
        let expected = profile
            .parent()
            .expect("profile parent")
            .join("other")
            .join("folder");
        assert_eq!(expand_user("~other\\folder"), expected.to_string_lossy());
    }

    #[cfg(not(windows))]
    #[test]
    fn command_string_to_argv_expands_posix_env_vars() {
        let path_value = std::env::var("PATH").expect("PATH is set");
        assert_eq!(
            command_string_to_argv(Some("$PATH")),
            vec![path_value.clone()]
        );
        let argv = command_string_to_argv(Some("$PATH https://example.com/$PATH"));
        assert_eq!(argv.first().map(String::as_str), Some(path_value.as_str()));
        assert_eq!(
            argv.get(1).map(String::as_str),
            Some("https://example.com/$PATH")
        );
    }

    #[test]
    fn command_string_to_argv_expands_tilde() {
        let argv = command_string_to_argv(Some("~/no-such-gdl-tool-xyz"));
        let home = home_dir().expect("home dir is set");
        assert!(
            argv.first()
                .is_some_and(|first| first.starts_with(&home.to_string_lossy().into_owned()))
        );
    }

    #[test]
    fn executable_availability_rejects_missing_and_directories() {
        // Ported from tests/test_core.py.
        let dir = temp_test_dir("avail");
        assert!(!command_executable_available(Some(
            dir.to_string_lossy().as_ref()
        )));
        assert!(!command_executable_available(Some(
            dir.join("missing.exe").to_string_lossy().as_ref()
        )));
        assert!(!_executable_file_available(&dir));
        assert!(!command_executable_available(None));
        assert!(!command_executable_available(Some("")));
        assert!(!command_executable_available(Some("   ")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_gallery_dl_on_path_only_returns_gallery_dl_executable() {
        // Environment-dependent (the dev machine has gallery-dl on
        // PATH, CI may not), but any hit must be a gallery-dl
        // executable path, never the bundled engine command.
        if let Some(found) = find_gallery_dl_on_path() {
            let lowered = found.to_lowercase();
            assert!(
                lowered.ends_with("gallery-dl") || lowered.ends_with("gallery-dl.exe"),
                "unexpected PATH gallery-dl: {found}"
            );
            assert!(command_executable_available(Some(&found)));
        }
    }

    #[test]
    fn executable_path_with_spaces_round_trips_through_command_parser() {
        #[cfg(windows)]
        let executable = r"C:\Program Files\gallery-dl.exe";
        #[cfg(not(windows))]
        let executable = "/opt/Program Files/gallery-dl";
        let command = quote_arg_for_preview(executable);
        assert_eq!(
            command_string_to_argv(Some(&command)),
            vec![executable.to_owned()]
        );
    }

    #[test]
    fn executable_availability_accepts_current_exe() {
        // Ported from tests/test_core.py / test_audit_round8.py: the real
        // running executable (sys.executable there) is available, quoted or not.
        let exe = std::env::current_exe().expect("current exe");
        let text = exe.to_string_lossy().into_owned();
        assert!(command_executable_available(Some(&text)));
        let quoted = format!("\"{text}\" -m gallery_dl");
        assert!(command_executable_available(Some(&quoted)));
        assert!(!command_executable_available(Some(
            "definitely-not-a-real-command-gdl-xyz"
        )));
    }

    #[cfg(windows)]
    #[test]
    fn executable_availability_windows_pe_checks() {
        // Ported from tests/test_audit_round8.py.
        let dir = temp_test_dir("pe");
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).expect("write fixture");
            path
        };
        assert!(!command_executable_available(Some(
            write("broken.exe", b"not a PE file")
                .to_string_lossy()
                .as_ref()
        )));
        assert!(!command_executable_available(Some(
            write("partial.exe", b"MZ").to_string_lossy().as_ref()
        )));
        assert!(!command_executable_available(Some(
            write("script.py", b"print(1)").to_string_lossy().as_ref()
        )));
        // .bat passes by suffix alone.
        assert!(command_executable_available(Some(
            write("run.bat", b"").to_string_lossy().as_ref()
        )));
        // Minimal valid PE header.
        let mut pe = vec![0_u8; 64];
        pe[..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64_u32.to_le_bytes());
        pe.extend_from_slice(b"PE\0\0");
        assert!(_executable_file_available(&write("good.exe", &pe)));
        // PE offset pointing past the signature fails.
        let mut bad_offset = vec![0_u8; 64];
        bad_offset[..2].copy_from_slice(b"MZ");
        bad_offset[60..64].copy_from_slice(&4096_u32.to_le_bytes());
        bad_offset.extend_from_slice(b"PE\0\0");
        assert!(!_executable_file_available(&write(
            "bad-offset.exe",
            &bad_offset
        )));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn executable_availability_bare_name_via_path() {
        assert!(command_executable_available(Some("cmd")));
    }

    #[cfg(unix)]
    #[test]
    fn executable_availability_posix_needs_execute_bit() {
        // Ported from tests/test_core.py::test_posix_command_path_must_have_execute_permission.
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_test_dir("posix");
        let file = dir.join("gallery-dl");
        std::fs::write(&file, b"#!/bin/sh\n").expect("write fixture");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert!(!command_executable_available(Some(
            file.to_string_lossy().as_ref()
        )));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
        assert!(command_executable_available(Some(
            file.to_string_lossy().as_ref()
        )));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn executable_availability_bare_name_via_path_unix() {
        assert!(command_executable_available(Some("sh")));
    }

    #[test]
    fn engine_command_for_bundled_executable_round_trips() {
        // Ported from tests/test_internal_engine.py.
        #[cfg(windows)]
        let bundled_str = r"C:\Portable App\GdlScrape.exe";
        #[cfg(not(windows))]
        let bundled_str = "/tmp/Portable App/GdlScrape.exe";
        let bundled = Path::new(bundled_str);
        let command = engine_command_for_executable(bundled).expect("engine command");
        assert_eq!(
            command_string_to_argv(Some(&command)),
            s(&[bundled_str, "--gallery-dl"])
        );
        assert!(engine_command_for_executable(Path::new("python.exe")).is_none());
        assert!(engine_command_for_executable(Path::new("gallery-dl.exe")).is_none());
    }
}
