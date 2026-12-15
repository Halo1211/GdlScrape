//! Non-GUI ("pure") port of `gallery_dl_app/advanced_tools.py`.
//!
//! The Python module is an `AdvancedToolsMixin` whose methods mostly build
//! Qt dialogs. Everything that does not need a widget is ported here:
//! the legacy Command Builder's command/row construction, URL checks,
//! preview warnings and preset application; the gallery-dl config template
//! generator; the command guide texts; unfinished-queue selection; compact
//! mode values; history-record building; import-preview and group-queue
//! message construction; service-policy / retry-strategy editor save logic;
//! the dry-run validator message (over a caller-supplied command builder);
//! output-folder-by-tag rewriting; and the archive-path assistant snippet.
//!
//! GUI omissions (dialogs, widgets, clipboard, tray icon, timers, file
//! pickers, QMessageBox prompts, `openpyxl` XLSX export, the
//! `DownloadWorker` QThread and the close-event shutdown dance) stay with
//! the future GUI; only the values they display or collect are modelled.
//! Per Python method:
//!
//! | Python (`AdvancedToolsMixin`) | Rust | Status |
//! | --- | --- | --- |
//! | `_legacy_open_command_builder` (dialog) | [`CommandBuilderFields`] + `preset_key`/`cookies_browser_key`/`add_opt`/`add_many_o_options`/`classify_builder_url`/`builder_preview_warnings`/`apply_legacy_preset`/`append_builder_txt`/`append_builder_csv` | pure core ported; widgets/clipboard/XLSX: GUI, nanti |
//! | `gallery_dl_config_template_text` | [`gallery_dl_config_template_text`] | ✅ (widget values are parameters) |
//! | `gallery_dl_command_guide_text` | [`gallery_dl_command_guide_text`] | ✅ |
//! | `generate_config_template` | [`write_config_template`] / [`config_template_default_path`] | ✅ except the save dialog |
//! | `resume_unfinished_queue` | [`resume_unfinished_indices`] | ✅ except flush/start (GUI/queue) |
//! | `save_project_profile` / `load_project_profile` / `export_settings_snapshot` | `profile_file_name` / `settings_snapshot_file_name` | file dialogs + `session_data`/`apply_session_data` (system-tools port): GUI, nanti |
//! | `set_compact_mode` / `toggle_compact_mode` | [`compact_mode_layout`] / [`toggled_compact_mode`] / [`compact_mode_message`] | values ported; widget resize/visibility: GUI, nanti |
//! | `write_history` | [`build_history_record`] / [`format_timestamp_string`] | ✅ (store write is the caller's `FeatureStore::record_history` call) |
//! | `load_history_table` / `clear_history` | — | table/confirm widgets: GUI, nanti |
//! | `notify_finished` | [`finished_notification_message`] | tray icon: GUI, nanti |
//! | `import_preview_dialog` | [`import_preview_message`] / [`import_source_kind`] | ✅ except the file dialog/message box |
//! | `open_service_policy_editor` | [`save_service_policy_rows`] / [`service_policy_editor_row_count`] | save logic ✅; table widget: GUI, nanti |
//! | `open_retry_strategy_editor` | [`RETRY_STRATEGY_NAMES`] / [`retry_strategy_editor_checked`] | names/defaults ✅; checkboxes: GUI, nanti |
//! | `group_queue_dialog` | [`group_queue_message`] / [`sort_jobs_by_service`] / [`sort_jobs_by_tag`] | ✅ except the dialog/sort buttons |
//! | `dry_run_validator` | [`dry_run_validate`] / [`dry_run_message`] | message logic ✅ over a builder closure; `DownloadWorker`/temp account config: caller, nanti |
//! | `apply_output_folder_by_tag` | [`apply_output_folder_by_tag`] | rewrite ✅; folder picker/confirm: GUI, nanti |
//! | `archive_path_assistant` | [`archive_assistant_snippet`] / [`archive_default_path`] | ✅ except save dialog/clipboard |
//! | `dragEnterEvent` / `dropEvent` | [`combine_dropped_database_texts`] / [`dropped_files_label`] / [`import_source_kind`] | text combining ✅; drag events: GUI, nanti |
//! | `closeEvent` | [`unfinished_after_close`] | set difference ✅; shutdown sequence: GUI, nanti |
//!
//! Architecture rules (ARCHITECTURE.md) are preserved: this module never
//! spawns a process (hence never `shell=True`; commands are argv lists or
//! preview strings built with `gdl_core::quote_arg_for_preview`), every
//! URL/message that reaches a log, preview or spreadsheet export goes
//! through `gdl_core` redaction / `sanitize_spreadsheet_cell`, and the
//! only blocking work (TXT/CSV appends, atomic config-template write) is
//! plain filesystem calls the caller must keep off the GUI thread.
//!
//! [`gdl_tools`] does not depend on `serde_json`, so the config template
//! is rendered by the small ordered JSON writer below, byte-compatible
//! with Python's `json.dumps(..., indent=4, ensure_ascii=False)`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gdl_core::{
    DownloadJob, JobResult, ServicePolicy, TextEncoding, atomic_write_text_with, classify_error,
    command_with_destination, parse_text_database, quote_arg_for_preview, redact_sensitive_argv,
    redact_sensitive_text, safe_expand_path, safe_filename, sanitize_spreadsheet_cell,
    split_command,
};

/// Sort queue jobs using the same tuple ordering as the Python queue actions.
pub fn do_sort(jobs: &mut [DownloadJob], by_tag: bool) {
    if by_tag {
        jobs.sort_by(|a, b| (&a.tag, &a.service, &a.url).cmp(&(&b.tag, &b.service, &b.url)));
    } else {
        jobs.sort_by(|a, b| (&a.service, &a.tag, &a.url).cmp(&(&b.service, &b.tag, &b.url)));
    }
}

// ---------------------------------------------------------------------------
// Legacy Command Builder: preset / cookie combo labels
// ---------------------------------------------------------------------------

/// English preset labels of the legacy Command Builder, in combo order.
pub const PRESET_ITEMS_EN: &[&str] = &[
    "Basic download",
    "Download to selected folder",
    "Safe slow mode",
    "Preview only / simulate",
    "Get direct media URLs",
    "Range 1-20",
    "Use browser cookies",
    "Archive skip downloaded",
    "Metadata + info JSON",
    "Windows-safe filenames",
    "Keyword discovery (-K)",
    "Extractor debug info (-E)",
    "JSON metadata audit",
    "Rate-limit friendly",
    "Write logs + error file",
    "ZIP archive output",
    "CBZ manga archive",
    "Date filter example",
    "Tag whitelist example",
    "File size filter example",
    "SSL certificate bypass",
    "HypnoHub cautious mode",
    "Rule34 cautious mode",
    "Booru tag batch",
    "Resume large batch",
];

/// Indonesian preset labels of the legacy Command Builder, in combo order.
pub const PRESET_ITEMS_ID: &[&str] = &[
    "Download dasar",
    "Download ke folder terpilih",
    "Mode lambat aman",
    "Pratinjau saja / simulasi",
    "Ambil URL media langsung",
    "Rentang 1-20",
    "Pakai cookies browser",
    "Arsip skip yang sudah diunduh",
    "Metadata + info JSON",
    "Nama file aman Windows",
    "Cari keyword (-K)",
    "Info debug extractor (-E)",
    "Audit metadata JSON",
    "Ramah rate-limit",
    "Tulis log + file error",
    "Output arsip ZIP",
    "Arsip manga CBZ",
    "Contoh filter tanggal",
    "Contoh whitelist tag",
    "Contoh filter ukuran file",
    "Bypass sertifikat SSL",
    "Mode hati-hati HypnoHub",
    "Mode hati-hati Rule34",
    "Batch tag booru",
    "Lanjutkan batch besar",
];

/// English browser-cookies combo labels of the legacy Command Builder.
pub const COOKIES_ITEMS_EN: &[&str] = &[
    "none",
    "use GUI selection",
    "chrome",
    "firefox",
    "edge",
    "brave",
    "chromium",
    "opera",
];

/// Indonesian browser-cookies combo labels of the legacy Command Builder.
pub const COOKIES_ITEMS_ID: &[&str] = &[
    "tidak ada",
    "pakai pilihan GUI",
    "chrome",
    "firefox",
    "edge",
    "brave",
    "chromium",
    "opera",
];

/// `preset_key(name)`: map an Indonesian preset label to its English key,
/// passing unknown names through unchanged (`dict(zip(id, en)).get(name, name)`).
pub fn preset_key(name: &str) -> &str {
    for (id_label, en_label) in PRESET_ITEMS_ID.iter().zip(PRESET_ITEMS_EN.iter()) {
        if *id_label == name {
            return en_label;
        }
    }
    name
}

/// Map a cookies-combo display text to its canonical key, the same
/// `dict(zip(cookies_items_id, cookies_items_en)).get(text, text)` lookup
/// the builder applies before lower-casing.
pub fn cookies_browser_key(text: &str) -> &str {
    for (id_label, en_label) in COOKIES_ITEMS_ID.iter().zip(COOKIES_ITEMS_EN.iter()) {
        if *id_label == text {
            return en_label;
        }
    }
    text
}

/// `add_opt(parts, flag, value)`: append `[flag, value]` when the trimmed
/// value is non-empty.
pub fn add_opt(parts: &mut Vec<String>, flag: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        parts.push(flag.to_owned());
        parts.push(value.to_owned());
    }
}

/// `add_many_o_options(parts, raw)`: split on `[;\n]+`, trim each chunk and
/// append one `-o chunk` pair per non-empty chunk.
pub fn add_many_o_options(parts: &mut Vec<String>, raw: &str) {
    if raw.trim().is_empty() {
        return;
    }
    for chunk in raw.split([';', '\n']) {
        let chunk = chunk.trim();
        if !chunk.is_empty() {
            parts.push("-o".to_owned());
            parts.push(chunk.to_owned());
        }
    }
}

// ---------------------------------------------------------------------------
// Legacy Command Builder: fields, command/row construction
// ---------------------------------------------------------------------------

/// External widget state the legacy builder reads while assembling a
/// command (GUI combo / config file existence), passed in by the caller.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuilderContext<'a> {
    /// `self.config_path` (the GUI's current `--config` file).
    pub config_path: Option<&'a str>,
    /// Whether that config path currently is a file
    /// (`Path(...).expanduser().is_file()` in Python).
    pub config_is_file: bool,
    /// `self.combo_cookies.currentText()` (main-window cookies combo).
    pub gui_cookies_browser: &'a str,
}

/// Every text/spin/check widget value of the legacy Command Builder dialog,
/// as plain data (the dialog itself is GUI, nanti).
#[derive(Clone, Debug, PartialEq)]
pub struct CommandBuilderFields {
    pub url: String,
    pub dest: String,
    pub exact_dir: String,
    pub filename: String,
    pub tag: String,
    pub notes: String,
    pub range: String,
    pub post_range: String,
    pub child_range: String,
    pub date_after: String,
    pub date_before: String,
    pub sleep: String,
    pub sleep_request: String,
    pub sleep_429: String,
    pub sleep_skip: String,
    pub sleep_extractor: String,
    pub sleep_retries: String,
    pub retries: i64,
    pub limit_rate: String,
    pub chunk_size: String,
    pub filesize_min: String,
    pub filesize_max: String,
    pub timeout: i64,
    pub archive_path: String,
    pub abort_after: String,
    pub terminate_after: String,
    /// Cookies-browser combo *display* text (may be an Indonesian label).
    pub cookies_browser: String,
    pub cookies_file: String,
    pub cookies_export: String,
    pub proxy: String,
    pub user_agent: String,
    pub option_kv: String,
    pub filter: String,
    pub post_filter: String,
    pub child_filter: String,
    pub blacklist: String,
    pub whitelist: String,
    pub tags_blacklist: String,
    pub tags_whitelist: String,
    pub print_format: String,
    pub print_to_file: String,
    pub write_log: String,
    pub error_file: String,
    pub unsupported_file: String,
    pub config_json: String,
    pub extra: String,
    pub use_config: bool,
    pub simulate: bool,
    pub get_urls: bool,
    pub dump_json: bool,
    pub list_keywords: bool,
    pub extractor_info: bool,
    pub write_metadata: bool,
    pub write_info_json: bool,
    pub zip: bool,
    pub cbz: bool,
    pub no_part: bool,
    pub no_mtime: bool,
    pub windows_names: bool,
    pub no_cert: bool,
    pub no_skip: bool,
    pub config_ignore: bool,
    pub netrc: bool,
    pub quiet: bool,
    pub warning: bool,
    pub verbose: bool,
    pub no_input: bool,
    pub no_colors: bool,
    pub write_pages: bool,
    pub print_traffic: bool,
    pub resolve_urls: bool,
    pub resolve_json: bool,
    pub no_download: bool,
}

impl Default for CommandBuilderFields {
    fn default() -> Self {
        Self {
            url: String::new(),
            dest: String::new(),
            exact_dir: String::new(),
            filename: String::new(),
            tag: String::new(),
            notes: String::new(),
            range: String::new(),
            post_range: String::new(),
            child_range: String::new(),
            date_after: String::new(),
            date_before: String::new(),
            sleep: String::new(),
            sleep_request: String::new(),
            sleep_429: String::new(),
            sleep_skip: String::new(),
            sleep_extractor: String::new(),
            sleep_retries: String::new(),
            retries: 0,
            limit_rate: String::new(),
            chunk_size: String::new(),
            filesize_min: String::new(),
            filesize_max: String::new(),
            timeout: 0,
            archive_path: String::new(),
            abort_after: String::new(),
            terminate_after: String::new(),
            cookies_browser: "none".to_owned(),
            cookies_file: String::new(),
            cookies_export: String::new(),
            proxy: String::new(),
            user_agent: String::new(),
            option_kv: String::new(),
            filter: String::new(),
            post_filter: String::new(),
            child_filter: String::new(),
            blacklist: String::new(),
            whitelist: String::new(),
            tags_blacklist: String::new(),
            tags_whitelist: String::new(),
            print_format: String::new(),
            print_to_file: String::new(),
            write_log: String::new(),
            error_file: String::new(),
            unsupported_file: String::new(),
            config_json: String::new(),
            extra: String::new(),
            use_config: false,
            simulate: false,
            get_urls: false,
            dump_json: false,
            list_keywords: false,
            extractor_info: false,
            write_metadata: false,
            write_info_json: false,
            zip: false,
            cbz: false,
            no_part: false,
            no_mtime: false,
            windows_names: false,
            no_cert: false,
            no_skip: false,
            config_ignore: false,
            netrc: false,
            quiet: false,
            warning: false,
            verbose: false,
            no_input: false,
            no_colors: false,
            write_pages: false,
            print_traffic: false,
            resolve_urls: false,
            resolve_json: false,
            no_download: false,
        }
    }
}

/// One sanitized database row of the legacy builder (`current_row()`),
/// in CSV/XLSX header order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuilderRow {
    pub url: String,
    pub destination: String,
    pub extra_args: String,
    pub enabled: String,
    pub tag: String,
    pub notes: String,
    pub command: String,
}

/// Column headers shared by the builder's CSV/XLSX database exports.
pub const BUILDER_DATABASE_HEADERS: [&str; 7] = [
    "url",
    "destination",
    "extra_args",
    "enabled",
    "tag",
    "notes",
    "command",
];

impl CommandBuilderFields {
    /// `current_parts()`: assemble the argv list in the Python order.
    pub fn parts(&self, ctx: &BuilderContext<'_>) -> Vec<String> {
        let mut parts: Vec<String> = vec!["gallery-dl".to_owned()];
        if self.use_config
            && let Some(config_path) = ctx.config_path
            && ctx.config_is_file
        {
            parts.push("--config".to_owned());
            parts.push(config_path.to_owned());
        }
        add_opt(&mut parts, "-d", &self.dest);
        add_opt(&mut parts, "-D", &self.exact_dir);
        add_opt(&mut parts, "-f", &self.filename);
        add_opt(&mut parts, "--range", &self.range);
        add_opt(&mut parts, "--post-range", &self.post_range);
        add_opt(&mut parts, "--child-range", &self.child_range);
        add_opt(&mut parts, "--date-after", &self.date_after);
        add_opt(&mut parts, "--date-before", &self.date_before);
        add_opt(&mut parts, "--sleep", &self.sleep);
        add_opt(&mut parts, "--sleep-request", &self.sleep_request);
        if !self.sleep_429.trim().is_empty() {
            parts.push("-o".to_owned());
            parts.push(format!("sleep-429={}", self.sleep_429.trim()));
        }
        add_opt(&mut parts, "--sleep-skip", &self.sleep_skip);
        add_opt(&mut parts, "--sleep-extractor", &self.sleep_extractor);
        if !self.sleep_retries.trim().is_empty() {
            parts.push("-o".to_owned());
            parts.push(format!("sleep-retries={}", self.sleep_retries.trim()));
        }
        if self.retries > 0 {
            parts.push("-R".to_owned());
            parts.push(self.retries.to_string());
        }
        add_opt(&mut parts, "--limit-rate", &self.limit_rate);
        add_opt(&mut parts, "--chunk-size", &self.chunk_size);
        add_opt(&mut parts, "--filesize-min", &self.filesize_min);
        add_opt(&mut parts, "--filesize-max", &self.filesize_max);
        if self.timeout > 0 {
            parts.push("--http-timeout".to_owned());
            parts.push(self.timeout.to_string());
        }
        add_opt(&mut parts, "--download-archive", &self.archive_path);
        add_opt(&mut parts, "-A", &self.abort_after);
        add_opt(&mut parts, "-T", &self.terminate_after);
        let browser_text = self.cookies_browser.trim();
        let mut browser = cookies_browser_key(browser_text).to_lowercase();
        if browser == "use gui selection" {
            browser = ctx.gui_cookies_browser.trim().to_lowercase();
        }
        if !browser.is_empty() && browser != "none" {
            parts.push("--cookies-from-browser".to_owned());
            parts.push(browser);
        }
        add_opt(&mut parts, "-C", &self.cookies_file);
        add_opt(&mut parts, "--cookies-export", &self.cookies_export);
        add_opt(&mut parts, "--proxy", &self.proxy);
        add_opt(&mut parts, "-a", &self.user_agent);
        add_many_o_options(&mut parts, &self.option_kv);
        add_opt(&mut parts, "--filter", &self.filter);
        add_opt(&mut parts, "--post-filter", &self.post_filter);
        add_opt(&mut parts, "--child-filter", &self.child_filter);
        add_opt(&mut parts, "--blacklist", &self.blacklist);
        add_opt(&mut parts, "--whitelist", &self.whitelist);
        add_opt(&mut parts, "--tags-blacklist", &self.tags_blacklist);
        add_opt(&mut parts, "--tags-whitelist", &self.tags_whitelist);
        if !self.print_format.trim().is_empty() && !self.print_to_file.trim().is_empty() {
            parts.push("--print-to-file".to_owned());
            parts.push(self.print_format.trim().to_owned());
            parts.push(self.print_to_file.trim().to_owned());
        } else {
            add_opt(&mut parts, "-N", &self.print_format);
        }
        add_opt(&mut parts, "--write-log", &self.write_log);
        add_opt(&mut parts, "-e", &self.error_file);
        add_opt(&mut parts, "--write-unsupported", &self.unsupported_file);
        add_opt(&mut parts, "--config-json", &self.config_json);
        for (enabled, flag) in [
            (self.simulate, "-s"),
            (self.get_urls, "-g"),
            (self.dump_json, "-j"),
            (self.list_keywords, "-K"),
            (self.extractor_info, "-E"),
            (self.write_metadata, "--write-metadata"),
            (self.write_info_json, "--write-info-json"),
            (self.zip, "--zip"),
            (self.cbz, "--cbz"),
            (self.no_part, "--no-part"),
            (self.no_mtime, "--no-mtime"),
            (self.windows_names, "--windows-filenames"),
            (self.no_cert, "--no-check-certificate"),
            (self.no_skip, "--no-skip"),
            (self.config_ignore, "--config-ignore"),
            (self.netrc, "--netrc"),
            (self.quiet, "-q"),
            (self.warning, "-w"),
            (self.verbose, "-v"),
            (self.no_input, "--no-input"),
            (self.no_colors, "--no-colors"),
            (self.write_pages, "--write-pages"),
            (self.print_traffic, "--print-traffic"),
            (self.resolve_urls, "-G"),
            (self.resolve_json, "-J"),
            (self.no_download, "--no-download"),
        ] {
            if enabled {
                parts.push(flag.to_owned());
            }
        }
        if !self.extra.trim().is_empty() {
            parts.extend(split_command(self.extra.trim()));
        }
        if !self.url.trim().is_empty() {
            parts.push(self.url.trim().to_owned());
        }
        parts
    }

    /// `current_command()`: the preview-quoted command string.
    pub fn command(&self, ctx: &BuilderContext<'_>) -> String {
        self.parts(ctx)
            .iter()
            .map(|part| quote_arg_for_preview(part))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// `current_row()`: database row with every cell passed through
    /// `sanitize_spreadsheet_cell` (formula-injection guard).
    pub fn row(&self, ctx: &BuilderContext<'_>) -> BuilderRow {
        let sanitize = sanitize_spreadsheet_cell;
        BuilderRow {
            url: sanitize(self.url.trim()),
            destination: sanitize(self.dest.trim()),
            extra_args: sanitize(self.extra.trim()),
            enabled: sanitize("true"),
            tag: sanitize(self.tag.trim()),
            notes: sanitize(self.notes.trim()),
            command: sanitize(&self.command(ctx)),
        }
    }
}

// ---------------------------------------------------------------------------
// Legacy Command Builder: URL validation (`ensure_url` without the prompts)
// ---------------------------------------------------------------------------

/// Classification of the builder URL field, mirroring the sequential
/// checks (and confirmation prompts) of Python's `ensure_url()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuilderUrlCheck {
    /// Non-empty single line, no option flag, normal-looking URL.
    Ok,
    /// Empty after trimming — hard error.
    Empty,
    /// Contains CR/LF — hard error.
    Multiline,
    /// Starts with `-` — hard error.
    OptionFlag,
    /// Contains a space/tab — Python asks before quoting it as one argument.
    Whitespace,
    /// Neither `http(s)://` nor an extractor-prefixed URL — Python asks.
    Unusual,
}

/// Whether a trimmed builder URL has a normal form: `http(s)://...`,
/// `r:http(s)://...`, or `something:http(s)://...` (the Python regex
/// `^[A-Za-z0-9_.+-]+:https?://`, case-sensitive).
pub fn builder_url_looks_normal(url: &str) -> bool {
    let url = url.trim();
    if url.starts_with("http://") || url.starts_with("https://") {
        return true;
    }
    if url.starts_with("r:http://") || url.starts_with("r:https://") {
        return true;
    }
    let Some(colon) = url.find(':') else {
        return false;
    };
    let prefix = &url[..colon];
    let rest = &url[colon + 1..];
    !prefix.is_empty()
        && prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
        && (rest.starts_with("http://") || rest.starts_with("https://"))
}

/// Classify the builder URL field like `ensure_url()` does (on the
/// trimmed text). `Whitespace` is reported before `Unusual`, matching
/// the order of the Python confirmation prompts.
pub fn classify_builder_url(url: &str) -> BuilderUrlCheck {
    let raw = url.trim();
    if raw.is_empty() {
        return BuilderUrlCheck::Empty;
    }
    if raw.contains('\r') || raw.contains('\n') {
        return BuilderUrlCheck::Multiline;
    }
    if raw.starts_with('-') {
        return BuilderUrlCheck::OptionFlag;
    }
    if raw.contains(' ') || raw.contains('\t') {
        return BuilderUrlCheck::Whitespace;
    }
    if !builder_url_looks_normal(raw) {
        return BuilderUrlCheck::Unusual;
    }
    BuilderUrlCheck::Ok
}

/// The hard-error message `ensure_url()` shows for a check, in English or
/// Indonesian; confirmation-only checks (`Whitespace`/`Unusual`/`Ok`)
/// return `None` here (see [`builder_url_prompt`]).
pub fn builder_url_error(check: BuilderUrlCheck, indonesian: bool) -> Option<&'static str> {
    match (check, indonesian) {
        (BuilderUrlCheck::Empty, false) => Some("URL is required."),
        (BuilderUrlCheck::Empty, true) => Some("URL wajib diisi."),
        (BuilderUrlCheck::Multiline, false) => Some("URL must be a single line."),
        (BuilderUrlCheck::Multiline, true) => Some("URL harus satu baris."),
        (BuilderUrlCheck::OptionFlag, false) => Some("URL cannot start with an option flag."),
        (BuilderUrlCheck::OptionFlag, true) => Some("URL tidak boleh diawali flag opsi."),
        _ => None,
    }
}

/// The `(title, message)` of the confirmation prompt `ensure_url()` shows
/// for the `Whitespace`/`Unusual` checks; `None` for the other checks.
pub fn builder_url_prompt(
    check: BuilderUrlCheck,
    indonesian: bool,
) -> Option<(&'static str, &'static str)> {
    match (check, indonesian) {
        (BuilderUrlCheck::Whitespace, false) => Some((
            "URL contains whitespace",
            "The URL contains whitespace. The builder will quote it as one argument. Continue?",
        )),
        (BuilderUrlCheck::Whitespace, true) => Some((
            "URL berisi spasi",
            "URL berisi spasi. Builder akan mengutipnya sebagai satu argumen. Lanjutkan?",
        )),
        (BuilderUrlCheck::Unusual, false) => Some((
            "Unusual URL format",
            "This does not look like a normal URL or extractor-prefixed URL. gallery-dl may still support it. Continue?",
        )),
        (BuilderUrlCheck::Unusual, true) => Some((
            "Format URL tidak biasa",
            "Ini tidak terlihat seperti URL normal atau URL dengan prefix extractor. gallery-dl mungkin tetap mendukungnya. Lanjutkan?",
        )),
        _ => None,
    }
}

/// `refresh_preview()` issue list (without the `[WARNING] ` prefix).
pub fn builder_preview_warnings(fields: &CommandBuilderFields, indonesian: bool) -> Vec<String> {
    let pick = |en: &str, id: &str| {
        if indonesian {
            id.to_owned()
        } else {
            en.to_owned()
        }
    };
    let mut issues = Vec::new();
    if fields.url.trim().is_empty() {
        issues.push(pick("URL is still empty.", "URL masih kosong."));
    }
    if !fields.dest.trim().is_empty() && !fields.exact_dir.trim().is_empty() {
        issues.push(pick(
            "Both -d and -D are set. Use only one unless you know exactly why.",
            "-d dan -D sama-sama aktif. Gunakan salah satu kecuali memang sengaja.",
        ));
    }
    if fields.get_urls && (fields.write_metadata || fields.zip || fields.cbz) {
        issues.push(pick(
            "-g prints URLs instead of downloading, so post-processing options may not do what you expect.",
            "-g hanya mencetak URL, jadi opsi post-processing mungkin tidak berguna.",
        ));
    }
    if fields.zip && fields.cbz {
        issues.push(pick(
            "Both --zip and --cbz are enabled. Usually choose one archive type.",
            "--zip dan --cbz sama-sama aktif. Biasanya pilih salah satu format arsip.",
        ));
    }
    if fields.quiet && fields.verbose {
        issues.push(pick(
            "Quiet and verbose conflict conceptually. Choose one output mode.",
            "Quiet dan verbose bertabrakan secara konsep. Pilih salah satu mode output.",
        ));
    }
    if !fields.print_format.trim().is_empty() && fields.print_to_file.trim().is_empty() {
        issues.push(pick(
            "-N/--print writes to standard output. Use Print file if you want a file.",
            "-N/--print menulis ke standard output. Isi Print file jika ingin disimpan ke file.",
        ));
    }
    issues
}

/// `refresh_preview()` warning label text: issues joined with the
/// `[WARNING] ` prefix, or an empty string when there are none.
pub fn builder_preview_warning_text(fields: &CommandBuilderFields, indonesian: bool) -> String {
    builder_preview_warnings(fields, indonesian)
        .iter()
        .map(|issue| format!("[WARNING] {issue}"))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Legacy Command Builder: presets (`apply_preset`)
// ---------------------------------------------------------------------------

/// Widget state `apply_preset` reads from the main window.
#[derive(Clone, Copy, Debug)]
pub struct PresetContext<'a> {
    /// `APP_DIR`.
    pub app_dir: &'a Path,
    /// Main-window output-folder text (`self.edit_output.text()`).
    pub output_text: &'a str,
    /// `self.spin_retries.value()`.
    pub spin_retries: i64,
    /// `self.combo_cookies.currentText()` (exact comparison, as in Python).
    pub gui_cookies_current_text: &'a str,
    /// Whether the UI is Indonesian (cookies combo reset label).
    pub indonesian: bool,
}

fn app_dir_file(app_dir: &Path, name: &str) -> String {
    app_dir.join(name).to_string_lossy().into_owned()
}

/// `apply_preset(name)`: clear the option fields (but not URL/destination/
/// tag/notes or the use-config checkbox), reset spins/combo/checks, then
/// apply the named preset. Unknown/"Basic download" presets only clear.
pub fn apply_legacy_preset(fields: &mut CommandBuilderFields, name: &str, ctx: &PresetContext<'_>) {
    let name = preset_key(name);
    // Clear only the option widgets, not URL/tag/notes/destination.
    fields.exact_dir.clear();
    fields.filename.clear();
    fields.range.clear();
    fields.post_range.clear();
    fields.child_range.clear();
    fields.date_after.clear();
    fields.date_before.clear();
    fields.sleep.clear();
    fields.sleep_request.clear();
    fields.sleep_429.clear();
    fields.sleep_skip.clear();
    fields.sleep_extractor.clear();
    fields.sleep_retries.clear();
    fields.limit_rate.clear();
    fields.chunk_size.clear();
    fields.filesize_min.clear();
    fields.filesize_max.clear();
    fields.archive_path.clear();
    fields.abort_after.clear();
    fields.terminate_after.clear();
    fields.cookies_file.clear();
    fields.cookies_export.clear();
    fields.proxy.clear();
    fields.user_agent.clear();
    fields.option_kv.clear();
    fields.filter.clear();
    fields.post_filter.clear();
    fields.child_filter.clear();
    fields.blacklist.clear();
    fields.whitelist.clear();
    fields.tags_blacklist.clear();
    fields.tags_whitelist.clear();
    fields.print_format.clear();
    fields.print_to_file.clear();
    fields.write_log.clear();
    fields.error_file.clear();
    fields.unsupported_file.clear();
    fields.config_json.clear();
    fields.extra.clear();
    fields.retries = 0;
    fields.timeout = 0;
    // Reset by index: the Indonesian combo's item 0 is "tidak ada".
    fields.cookies_browser = if ctx.indonesian { "tidak ada" } else { "none" }.to_owned();
    fields.simulate = false;
    fields.get_urls = false;
    fields.dump_json = false;
    fields.list_keywords = false;
    fields.extractor_info = false;
    fields.write_metadata = false;
    fields.write_info_json = false;
    fields.zip = false;
    fields.cbz = false;
    fields.no_part = false;
    fields.no_mtime = false;
    fields.windows_names = false;
    fields.no_cert = false;
    fields.no_skip = false;
    fields.config_ignore = false;
    fields.netrc = false;
    fields.quiet = false;
    fields.warning = false;
    fields.verbose = false;
    fields.no_input = false;
    fields.no_colors = false;
    fields.write_pages = false;
    fields.print_traffic = false;
    fields.resolve_urls = false;
    fields.resolve_json = false;
    fields.no_download = false;

    let spin = ctx.spin_retries;
    match name {
        "Download to selected folder" => {
            if fields.dest.trim().is_empty() {
                let output = ctx.output_text.trim();
                fields.dest = if output.is_empty() {
                    "./downloads".to_owned()
                } else {
                    output.to_owned()
                };
            }
        }
        "Safe slow mode" => {
            fields.sleep = "2.0-5.0".to_owned();
            fields.sleep_request = "1.0".to_owned();
            fields.sleep_429 = "60-300".to_owned();
            fields.retries = spin.max(4);
        }
        "Preview only / simulate" => fields.simulate = true,
        "Get direct media URLs" => fields.get_urls = true,
        "Range 1-20" => fields.range = "1-20".to_owned(),
        "Use browser cookies" => {
            fields.cookies_browser = if ctx.gui_cookies_current_text != "none" {
                if ctx.indonesian {
                    "pakai pilihan GUI".to_owned()
                } else {
                    "use GUI selection".to_owned()
                }
            } else {
                "firefox".to_owned()
            };
        }
        "Archive skip downloaded" => {
            fields.archive_path = app_dir_file(ctx.app_dir, "gallery-dl-archive.sqlite3");
        }
        "Metadata + info JSON" => {
            fields.write_metadata = true;
            fields.write_info_json = true;
        }
        "Windows-safe filenames" => fields.windows_names = true,
        "Keyword discovery (-K)" => {
            fields.list_keywords = true;
            fields.simulate = true;
        }
        "Extractor debug info (-E)" => {
            fields.extractor_info = true;
            fields.verbose = true;
        }
        "JSON metadata audit" => {
            fields.dump_json = true;
            fields.write_info_json = true;
        }
        "Rate-limit friendly" => {
            fields.sleep = "3.0-7.0".to_owned();
            fields.sleep_request = "1.0-2.5".to_owned();
            fields.sleep_429 = "120-600".to_owned();
            fields.retries = spin.max(6);
        }
        "Write logs + error file" => {
            fields.write_log = app_dir_file(ctx.app_dir, "gallery-dl-run.log");
            fields.error_file = app_dir_file(ctx.app_dir, "gallery-dl-errors.txt");
            fields.unsupported_file = app_dir_file(ctx.app_dir, "gallery-dl-unsupported.txt");
        }
        "ZIP archive output" => fields.zip = true,
        "CBZ manga archive" => fields.cbz = true,
        "Date filter example" => {
            fields.date_after = "2026-01-01".to_owned();
            fields.date_before = "2026-12-31".to_owned();
        }
        "Tag whitelist example" => fields.tags_whitelist = "highres,illustration".to_owned(),
        "File size filter example" => {
            fields.filesize_min = "100k".to_owned();
            fields.filesize_max = "50M".to_owned();
        }
        "SSL certificate bypass" => {
            fields.no_cert = true;
            fields.retries = spin.max(4);
            fields.timeout = 60;
            fields.verbose = true;
        }
        "HypnoHub cautious mode" => {
            if fields.url.trim().is_empty() {
                fields.url = "https://hypnohub.net/index.php?page=post&s=list&tags=TAG".to_owned();
            }
            fields.sleep_request = "2.0-5.0".to_owned();
            fields.sleep_429 = "120-600".to_owned();
            fields.sleep_retries = "60-300".to_owned();
            fields.retries = spin.max(6);
            fields.archive_path = app_dir_file(ctx.app_dir, "hypnohub-archive.sqlite3");
            fields.terminate_after = "5".to_owned();
            fields.windows_names = true;
            fields.no_input = true;
            fields.filename = "{id}_{md5}.{extension}".to_owned();
        }
        "Rule34 cautious mode" => {
            if fields.url.trim().is_empty() {
                fields.url = "https://rule34.xxx/index.php?page=post&s=list&tags=TAG".to_owned();
            }
            fields.sleep_request = "2.0-4.0".to_owned();
            fields.sleep_429 = "120-600".to_owned();
            fields.retries = spin.max(6);
            fields.archive_path = app_dir_file(ctx.app_dir, "rule34-archive.sqlite3");
            fields.terminate_after = "5".to_owned();
            fields.windows_names = true;
            fields.no_input = true;
        }
        "Booru tag batch" => {
            fields.sleep_request = "1.5-3.0".to_owned();
            fields.sleep_skip = "0.2-1.0".to_owned();
            fields.terminate_after = "8".to_owned();
            fields.archive_path = app_dir_file(ctx.app_dir, "booru-archive.sqlite3");
            fields.windows_names = true;
            fields.tags_blacklist = "animated_gif,lowres".to_owned();
        }
        "Resume large batch" => {
            fields.archive_path = app_dir_file(ctx.app_dir, "gallery-dl-archive.sqlite3");
            fields.retries = spin.max(8);
            fields.sleep_retries = "60-300".to_owned();
            fields.terminate_after = "10".to_owned();
            fields.no_part = false;
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Legacy Command Builder: TXT/CSV appends (dialogs/clipboard: GUI, nanti)
// ---------------------------------------------------------------------------

/// The chunk `append_txt` writes: a leading blank line when the file
/// already had content, an optional `# tag` header, then the command.
pub fn builder_txt_append_chunk(existing_nonempty: bool, tag: &str, command: &str) -> String {
    let mut out = String::new();
    if existing_nonempty {
        out.push('\n');
    }
    let tag = tag.trim();
    if !tag.is_empty() {
        out.push_str(&format!("# {tag}\n"));
    }
    out.push_str(command);
    out.push('\n');
    out
}

/// `append_txt`: append the builder chunk to `path`, creating parent
/// directories. Blocking filesystem work — keep off the GUI thread.
pub fn append_builder_txt(path: &Path, tag: &str, command: &str) -> Result<(), String> {
    let existed = path.metadata().is_ok_and(|meta| meta.len() > 0);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let chunk = builder_txt_append_chunk(existed, tag, command);
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(chunk.as_bytes()).map_err(|e| e.to_string())
}

fn csv_cell(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// One `csv.DictWriter` (default excel dialect) line with `\r\n` ending.
pub fn builder_csv_line(cells: &[&str]) -> String {
    let mut out = cells
        .iter()
        .map(|cell| csv_cell(cell))
        .collect::<Vec<_>>()
        .join(",");
    out.push_str("\r\n");
    out
}

/// The header plus row text `append_csv` writes to a new/empty file (the
/// UTF-8 BOM of the Python `utf-8-sig` open is added by
/// [`append_builder_csv`]).
pub fn builder_csv_append_text(row: &BuilderRow, include_header: bool) -> String {
    let values = [
        row.url.as_str(),
        row.destination.as_str(),
        row.extra_args.as_str(),
        row.enabled.as_str(),
        row.tag.as_str(),
        row.notes.as_str(),
        row.command.as_str(),
    ];
    let mut out = String::new();
    if include_header {
        out.push_str(&builder_csv_line(&BUILDER_DATABASE_HEADERS));
    }
    out.push_str(&builder_csv_line(&values));
    out
}

/// `append_csv`: append the sanitized row to `path` (UTF-8-SIG, header only
/// for a new/empty file), creating parent directories. Blocking work.
pub fn append_builder_csv(path: &Path, row: &BuilderRow) -> Result<(), String> {
    let new_file = !path.exists() || path.metadata().is_ok_and(|meta| meta.len() == 0);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    if new_file {
        file.write_all(&[0xef, 0xbb, 0xbf])
            .map_err(|e| e.to_string())?;
    }
    let text = builder_csv_append_text(row, new_file);
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Ordered JSON rendering (Python `json.dumps(indent=4)` compatible)
// ---------------------------------------------------------------------------

enum JsonValue {
    /// Raw number literal (`30.0`, `8`, ...), emitted verbatim.
    Number(String),
    Bool(bool),
    Null,
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

fn json_str(text: &str) -> JsonValue {
    JsonValue::Str(text.to_owned())
}

fn json_str_array(items: &[&str]) -> JsonValue {
    JsonValue::Array(items.iter().map(|item| json_str(item)).collect())
}

/// Python `json.dumps` string escaping. With `ensure_ascii`, non-ASCII is
/// emitted as `\uXXXX` (astral planes as surrogate pairs), like the
/// Python default; without it, characters are passed through raw.
pub fn json_escape(text: &str, ensure_ascii: bool) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if ensure_ascii && (c as u32) > 0x7f => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_json(value: &JsonValue, indent: usize, out: &mut String) {
    match value {
        JsonValue::Number(literal) => out.push_str(literal),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Null => out.push_str("null"),
        JsonValue::Str(text) => out.push_str(&json_escape(text, false)),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            let inner = indent + 4;
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&" ".repeat(inner));
                render_json(item, inner, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        JsonValue::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            let inner = indent + 4;
            out.push_str("{\n");
            for (index, (key, item)) in entries.iter().enumerate() {
                out.push_str(&" ".repeat(inner));
                out.push_str(&json_escape(key, false));
                out.push_str(": ");
                render_json(item, inner, out);
                if index + 1 < entries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

/// `dict.update` semantics: replace in place when the key exists
/// (keeping its position), otherwise append.
fn obj_set(entries: &mut Vec<(String, JsonValue)>, key: &str, value: JsonValue) {
    if let Some(slot) = entries.iter_mut().find(|(existing, _)| existing == key) {
        slot.1 = value;
    } else {
        entries.push((key.to_owned(), value));
    }
}

fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

// ---------------------------------------------------------------------------
// `gallery_dl_config_template_text`
// ---------------------------------------------------------------------------

/// Port of `gallery_dl_config_template_text(preset)`. The widget reads
/// (`edit_output`, `spin_retries`, cookies combo) and `APP_DIR` become
/// parameters; the result is byte-compatible with Python's
/// `json.dumps(base, indent=4, ensure_ascii=False)`, including key order
/// after each preset's `dict.update`.
pub fn gallery_dl_config_template_text(
    app_dir: &Path,
    output_text: &str,
    spin_retries: i64,
    cookies_browser: &str,
    preset: &str,
) -> String {
    let archive = slash_path(&app_dir.join("gallery-dl-archive.sqlite3"));
    let out_source = if output_text.is_empty() {
        "./downloads"
    } else {
        output_text
    };
    let out_dir = slash_path(&safe_expand_path(out_source));
    let retries = if spin_retries == 0 {
        4
    } else {
        spin_retries.max(4)
    };
    let mut extractor: Vec<(String, JsonValue)> = vec![
        ("base-directory".to_owned(), json_str(&out_dir)),
        (
            "directory".to_owned(),
            json_str_array(&[
                "{category}",
                "{subcategory}",
                "{user[id]|username|author|id}",
            ]),
        ),
        (
            "filename".to_owned(),
            json_str("{id}_{filename}.{extension}"),
        ),
        ("archive".to_owned(), json_str(&archive)),
        ("skip".to_owned(), json_str("abort:3")),
        ("retries".to_owned(), JsonValue::Number(retries.to_string())),
        ("timeout".to_owned(), JsonValue::Number("30.0".to_owned())),
        ("sleep-request".to_owned(), json_str("1.0-2.0")),
        ("sleep-429".to_owned(), json_str("120-600")),
        ("path-restrict".to_owned(), json_str("auto")),
        ("path-replace".to_owned(), json_str("_")),
        ("path-strip".to_owned(), json_str("auto")),
    ];
    let mut downloader: Vec<(String, JsonValue)> = vec![
        ("part".to_owned(), JsonValue::Bool(true)),
        ("mtime".to_owned(), JsonValue::Bool(true)),
        ("retries".to_owned(), JsonValue::Number(retries.to_string())),
        ("timeout".to_owned(), JsonValue::Number("30.0".to_owned())),
        ("rate".to_owned(), JsonValue::Null),
    ];
    let mut output: Vec<(String, JsonValue)> = vec![
        ("progress".to_owned(), JsonValue::Bool(true)),
        (
            "log".to_owned(),
            json_str("[{name}][{levelname}] {message}"),
        ),
        (
            "errorfile".to_owned(),
            json_str(&slash_path(&app_dir.join("gallery-dl-errors.txt"))),
        ),
        (
            "unsupportedfile".to_owned(),
            json_str(&slash_path(&app_dir.join("gallery-dl-unsupported.txt"))),
        ),
    ];

    let preset_source = if preset.is_empty() {
        "Safe default"
    } else {
        preset
    };
    let key = preset_source.to_lowercase();
    if key.contains("archive") {
        obj_set(&mut extractor, "archive", json_str(&archive));
        obj_set(&mut extractor, "archive-event", json_str("file"));
        obj_set(&mut extractor, "archive-mode", json_str("file"));
        obj_set(
            &mut extractor,
            "archive-pragma",
            json_str_array(&["journal_mode=WAL", "synchronous=NORMAL"]),
        );
        obj_set(&mut extractor, "skip", json_str("abort:5"));
    } else if key.contains("cookies") {
        let mut browser = cookies_browser.trim().to_lowercase();
        if browser.is_empty() || browser == "none" {
            browser = "firefox".to_owned();
        }
        obj_set(
            &mut extractor,
            "cookies",
            JsonValue::Array(vec![json_str(&browser)]),
        );
        obj_set(&mut extractor, "cookies-update", JsonValue::Bool(true));
        obj_set(&mut extractor, "parent-session", JsonValue::Bool(true));
    } else if key.contains("rate") {
        obj_set(&mut extractor, "sleep", json_str("2.0-5.0"));
        obj_set(&mut extractor, "sleep-request", json_str("1.5-3.0"));
        obj_set(&mut extractor, "sleep-retries", json_str("60-300"));
        obj_set(&mut extractor, "sleep-429", json_str("120-900"));
        obj_set(&mut extractor, "retries", JsonValue::Number("8".to_owned()));
        obj_set(
            &mut extractor,
            "retry-codes",
            JsonValue::Array(
                [429, 430, 500, 502, 503, 504]
                    .iter()
                    .map(|code| JsonValue::Number(code.to_string()))
                    .collect(),
            ),
        );
        obj_set(&mut downloader, "rate", json_str("800k-2M"));
        obj_set(
            &mut downloader,
            "retries",
            JsonValue::Number("8".to_owned()),
        );
    } else if key.contains("windows") {
        obj_set(&mut extractor, "path-restrict", json_str("windows"));
        obj_set(&mut extractor, "path-strip", json_str("windows"));
        obj_set(&mut extractor, "path-replace", json_str("_"));
        obj_set(&mut extractor, "path-extended", JsonValue::Bool(true));
        obj_set(
            &mut extractor,
            "filename",
            json_str("{id}_{title|filename}.{extension}"),
        );
    } else if key.contains("metadata") {
        obj_set(
            &mut extractor,
            "postprocessors",
            JsonValue::Array(vec![
                JsonValue::Object(vec![
                    ("name".to_owned(), json_str("metadata")),
                    ("mode".to_owned(), json_str("json")),
                ]),
                JsonValue::Object(vec![
                    ("name".to_owned(), json_str("metadata")),
                    ("mode".to_owned(), json_str("jsonl")),
                    ("extension".to_owned(), json_str("jsonl")),
                ]),
            ]),
        );
        obj_set(&mut output, "private", JsonValue::Bool(true));
        obj_set(&mut output, "num-to-str", JsonValue::Bool(false));
    } else if key.contains("site override") {
        obj_set(
            &mut extractor,
            "pixiv",
            JsonValue::Object(vec![
                (
                    "directory".to_owned(),
                    json_str_array(&["pixiv", "{user[id]} - {user[name]}"]),
                ),
                ("filename".to_owned(), json_str("{id}_p{num}.{extension}")),
                (
                    "archive".to_owned(),
                    json_str_array(&[":~", ".gallery-dl", "pixiv.sqlite3"]),
                ),
                ("sleep-request".to_owned(), json_str("1.0-2.5")),
            ]),
        );
        obj_set(
            &mut extractor,
            "twitter",
            JsonValue::Object(vec![
                (
                    "directory".to_owned(),
                    json_str_array(&["twitter", "{user[name]}"]),
                ),
                (
                    "filename".to_owned(),
                    json_str("{tweet_id}_{num}.{extension}"),
                ),
                ("sleep-request".to_owned(), json_str("2.0-4.0")),
            ]),
        );
    } else if key.contains("debug") {
        obj_set(&mut output, "mode", json_str("terminal"));
        obj_set(&mut output, "progress", JsonValue::Bool(true));
        obj_set(
            &mut output,
            "log",
            JsonValue::Object(vec![
                ("level".to_owned(), json_str("debug")),
                (
                    "format".to_owned(),
                    json_str("[{name}][{levelname}] {message}"),
                ),
            ]),
        );
        obj_set(
            &mut output,
            "logfile",
            json_str(&slash_path(&app_dir.join("gallery-dl-debug.log"))),
        );
        obj_set(&mut extractor, "write-pages", JsonValue::Bool(true));
        obj_set(&mut extractor, "retries", JsonValue::Number("1".to_owned()));
    }

    let root = JsonValue::Object(vec![
        ("extractor".to_owned(), JsonValue::Object(extractor)),
        ("downloader".to_owned(), JsonValue::Object(downloader)),
        ("output".to_owned(), JsonValue::Object(output)),
    ]);
    let mut out = String::new();
    render_json(&root, 0, &mut out);
    out
}

/// Default save path of `generate_config_template`:
/// `safe_expand_path(config_path or detect_config_path() or APP_DIR/"gallery-dl-config-template.json")`
/// (empty strings are falsy, like Python's `or`).
pub fn config_template_default_path(
    config_path: Option<&str>,
    detected_config: Option<&str>,
    app_dir: &Path,
) -> PathBuf {
    if let Some(path) = config_path.filter(|text| !text.is_empty()) {
        safe_expand_path(path)
    } else if let Some(path) = detected_config.filter(|text| !text.is_empty()) {
        safe_expand_path(path)
    } else {
        app_dir.join("gallery-dl-config-template.json")
    }
}

/// Write the "Safe default" template like `generate_config_template` does
/// after its save dialog: `json.dumps(template, indent=4)` plus a trailing
/// newline, atomically with `newline=""` (LF preserved). Blocking write.
pub fn write_config_template(
    path: &Path,
    app_dir: &Path,
    output_text: &str,
    spin_retries: i64,
    cookies_browser: &str,
) -> Result<(), String> {
    let mut text = gallery_dl_config_template_text(
        app_dir,
        output_text,
        spin_retries,
        cookies_browser,
        "Safe default",
    );
    text.push('\n');
    atomic_write_text_with(path, &text, TextEncoding::Utf8, Some(""), None)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// `gallery_dl_command_guide_text`
// ---------------------------------------------------------------------------

/// Indonesian Builder guide, verbatim from `gallery_dl_command_guide_text`.
pub const COMMAND_GUIDE_INDONESIAN: &str = r#"Panduan Lengkap Builder gallery-dl
=================================

Sumber resmi:
- Project: https://codeberg.org/mikf/gallery-dl
- Opsi command-line: https://gdl-org.github.io/docs/options.html
- Konfigurasi JSON: https://gdl-org.github.io/docs/configuration.html

1) Pola dasar
-------------
  gallery-dl [OPTIONS]... URLS...

Builder ini hanya menyusun command. Download tetap dijalankan oleh aplikasi utama melalui subprocess gallery-dl. Jadi command yang dibuat di Builder aman untuk ditinjau, disalin, disimpan ke TXT/CSV/XLSX, atau ditambahkan ke input utama.

2) Output folder: -d vs -D vs -f
--------------------------------
-d / --destination PATH
  Folder dasar output. Cocok untuk workflow umum.

-D / --directory PATH
  Folder exact. Gunakan jika ingin hasil masuk tepat ke folder itu.

-f / --filename FORMAT
  Format nama file. Gunakan keyword dari extractor. Cara mencari keyword:
    gallery-dl -K URL

Contoh:
  gallery-dl -d "D:\Rips" -f "{id}_{filename}.{extension}" URL

3) Anti download ulang: archive
-------------------------------
Pakai salah satu:
  gallery-dl --download-archive "D:\Rips\archive.sqlite3" URL

atau di config:
  {
      "extractor": {
          "archive": "D:/Rips/archive.sqlite3",
          "skip": "abort:5"
      }
  }

Catatan:
- Archive gallery-dl adalah database SQLite, bukan TXT biasa.
- File archive otomatis dibuat jika belum ada.
- Archive berbeda dari session GUI.

4) Cookies dan login
--------------------
Command cepat:
  gallery-dl --cookies-from-browser firefox URL
  gallery-dl --cookies-from-browser chrome URL
  gallery-dl -C cookies.txt URL

Config browser cookies:
  {
      "extractor": {
          "cookies": ["firefox"],
          "cookies-update": true
      }
  }

Config cookies.txt:
  {
      "extractor": {
          "cookies": "D:/cookies/site-cookies.txt"
      }
  }

Tips:
- Gunakan cookies jika situs butuh login, 403, forbidden, atau konten tidak muncul.
- Jangan bagikan file cookies ke orang lain.

5) Rate-limit dan stabilitas jaringan
-------------------------------------
Command:
  gallery-dl --sleep 2.0-5.0 --sleep-request 1.0-2.0 -o sleep-429=120-600 -R 8 URL

Config:
  {
      "extractor": {
          "sleep": "2.0-5.0",
          "sleep-request": "1.0-2.0",
          "sleep-retries": "60-300",
          "sleep-429": "120-600",
          "retries": 8,
          "timeout": 30.0
      },
      "downloader": {
          "rate": "800k-2M",
          "retries": 8,
          "timeout": 30.0
      }
  }

Gunakan preset ini jika sering kena 429, timeout, temporary failure, atau koneksi putus.

6) Selection filter
-------------------
Range:
  --range 1-20

Tanggal (key config khusus extractor; dukungan tergantung situs):
  -o date-min=2026-01-01
  -o date-max=2026-12-31

Ukuran:
  --filesize-min 100k
  --filesize-max 50M

Filter Python expression:
  --filter "image_width >= 1000 and extension in ('jpg', 'png')"

Tag/metadata situs memakai expression --filter setelah mengecek keyword dengan -K.

7) Output audit dan debug
-------------------------
Tidak download, hanya uji ekstraksi:
  gallery-dl -s URL

Cetak direct media URL:
  gallery-dl -g URL

Cetak metadata JSON:
  gallery-dl -j URL

Lihat keyword:
  gallery-dl -K URL

Info extractor:
  gallery-dl -E URL

Tulis log:
  gallery-dl --write-log gallery-dl.log -e failed.txt --write-unsupported unsupported.txt URL

8) Config file lengkap
----------------------
File config gallery-dl memakai format JSON. Struktur penting:

  {
      "extractor": {
          "base-directory": "D:/Rips/gallery-dl",
          "directory": ["{category}", "{subcategory}", "{user[id]|id}"],
          "filename": "{id}_{filename}.{extension}",
          "archive": "D:/Rips/archive.sqlite3",
          "skip": "abort:5",
          "cookies": ["firefox"],
          "sleep-request": "1.0-2.0",
          "sleep-429": "120-600",
          "retries": 8,
          "timeout": 30.0,
          "path-restrict": "auto",
          "path-replace": "_",
          "path-strip": "auto"
      },
      "downloader": {
          "part": true,
          "mtime": true,
          "rate": "800k-2M",
          "retries": 8,
          "timeout": 30.0
      },
      "output": {
          "progress": true,
          "log": "[{name}][{levelname}] {message}",
          "errorfile": "D:/Rips/errors.txt",
          "unsupportedfile": "D:/Rips/unsupported.txt"
      }
  }

Cara pakai config:
  gallery-dl --config "D:\Rips\gallery-dl-config.json" URL

atau lewat field System > Config di GUI.

PENTING:
- --config-json menerima PATH FILE, bukan isi JSON langsung.
- Untuk override cepat per command, gunakan -o KEY=VALUE.
- Contoh -o:
    gallery-dl -o extractor.sleep-request=2.0 -o downloader.rate=1M URL

9) Level config: global, category, subcategory
----------------------------------------------
Config bisa ditaruh di beberapa level:

Base/global extractor:
  extractor.filename

Per situs/category:
  extractor.pixiv.filename

Per subcategory:
  extractor.pixiv.user.filename

Contoh:
  {
      "extractor": {
          "filename": "{id}.{extension}",
          "pixiv": {
              "directory": ["pixiv", "{user[id]}"],
              "filename": "{id}_p{num}.{extension}"
          },
          "twitter": {
              "directory": ["twitter", "{user[name]}"],
              "filename": "{tweet_id}_{num}.{extension}"
          }
      }
  }

10) Preset yang disarankan
--------------------------
Awal aman:
  - Gunakan archive.
  - Gunakan sleep-request.
  - Gunakan cookies bila situs butuh login.
  - Mulai dari 1 sampai 3 worker.
  - Jalankan Command Preview sebelum Start.

Untuk debug:
  - Coba -s, -K, -E, atau -j.
  - Baca error log.
  - Periksa cookies/config/path.

11) Penyebab gagal paling umum
------------------------------
- URL tidak didukung extractor gallery-dl.
- Cookies belum dipasang untuk situs login-only.
- Config JSON tidak valid.
- Path Windows mengandung karakter terlarang.
- Tidak memakai archive, sehingga file lama dicek ulang.
- Terlalu agresif, memicu 429/rate-limit.
"#;

/// English Builder guide, verbatim from `gallery_dl_command_guide_text`.
pub const COMMAND_GUIDE_ENGLISH: &str = r#"Complete gallery-dl Builder Guide
=================================

Official sources:
- Project: https://codeberg.org/mikf/gallery-dl
- Command-line options: https://gdl-org.github.io/docs/options.html
- JSON configuration: https://gdl-org.github.io/docs/configuration.html

1) Basic pattern
----------------
  gallery-dl [OPTIONS]... URLS...

This Builder only creates commands. Downloads are still executed by the main app through a gallery-dl subprocess. You can review, copy, save, or append the generated command.

2) Output folder: -d vs -D vs -f
--------------------------------
-d / --destination PATH
  Base output folder. Best for normal use.

-D / --directory PATH
  Exact directory. Use when every file must go into one exact folder.

-f / --filename FORMAT
  Filename format. Use extractor keywords. Discover them with:
    gallery-dl -K URL

Example:
  gallery-dl -d "D:\Rips" -f "{id}_{filename}.{extension}" URL

3) Avoid duplicate downloads: archive
-------------------------------------
Command:
  gallery-dl --download-archive "D:\Rips\archive.sqlite3" URL

Config:
  {
      "extractor": {
          "archive": "D:/Rips/archive.sqlite3",
          "skip": "abort:5"
      }
  }

Notes:
- gallery-dl archive is an SQLite database, not a plain TXT file.
- Missing archive files are created automatically.
- The gallery-dl archive is separate from GUI sessions.

4) Cookies and login
--------------------
Quick command:
  gallery-dl --cookies-from-browser firefox URL
  gallery-dl --cookies-from-browser chrome URL
  gallery-dl -C cookies.txt URL

Browser cookies config:
  {
      "extractor": {
          "cookies": ["firefox"],
          "cookies-update": true
      }
  }

cookies.txt config:
  {
      "extractor": {
          "cookies": "D:/cookies/site-cookies.txt"
      }
  }

Tips:
- Use cookies for login-only pages, 403, forbidden, or missing content.
- Never share cookie files.

5) Rate-limit and network stability
-----------------------------------
Command:
  gallery-dl --sleep 2.0-5.0 --sleep-request 1.0-2.0 -o sleep-429=120-600 -R 8 URL

Config:
  {
      "extractor": {
          "sleep": "2.0-5.0",
          "sleep-request": "1.0-2.0",
          "sleep-retries": "60-300",
          "sleep-429": "120-600",
          "retries": 8,
          "timeout": 30.0
      },
      "downloader": {
          "rate": "800k-2M",
          "retries": 8,
          "timeout": 30.0
      }
  }

Use this for 429, timeouts, temporary failures, or unstable networks.

6) Selection filters
--------------------
Ranges:
  --range 1-20

Dates (extractor config keys; support is site-specific):
  -o date-min=2026-01-01
  -o date-max=2026-12-31

File sizes:
  --filesize-min 100k
  --filesize-max 50M

Python expression filter:
  --filter "image_width >= 1000 and extension in ('jpg', 'png')"

Use --filter for site tag/metadata expressions after inspecting keywords with -K.

7) Audit and debug output
-------------------------
Simulate extraction:
  gallery-dl -s URL

Print direct media URLs:
  gallery-dl -g URL

Print JSON metadata:
  gallery-dl -j URL

List keywords:
  gallery-dl -K URL

Extractor defaults/settings:
  gallery-dl -E URL

Write logs:
  gallery-dl --write-log gallery-dl.log -e failed.txt --write-unsupported unsupported.txt URL

8) Complete config file
-----------------------
gallery-dl config files use JSON. Important structure:

  {
      "extractor": {
          "base-directory": "D:/Rips/gallery-dl",
          "directory": ["{category}", "{subcategory}", "{user[id]|id}"],
          "filename": "{id}_{filename}.{extension}",
          "archive": "D:/Rips/archive.sqlite3",
          "skip": "abort:5",
          "cookies": ["firefox"],
          "sleep-request": "1.0-2.0",
          "sleep-429": "120-600",
          "retries": 8,
          "timeout": 30.0,
          "path-restrict": "auto",
          "path-replace": "_",
          "path-strip": "auto"
      },
      "downloader": {
          "part": true,
          "mtime": true,
          "rate": "800k-2M",
          "retries": 8,
          "timeout": 30.0
      },
      "output": {
          "progress": true,
          "log": "[{name}][{levelname}] {message}",
          "errorfile": "D:/Rips/errors.txt",
          "unsupportedfile": "D:/Rips/unsupported.txt"
      }
  }

Use config:
  gallery-dl --config "D:\Rips\gallery-dl-config.json" URL

or use System > Config in this GUI.

IMPORTANT:
- --config-json expects a FILE PATH, not inline JSON text.
- For quick per-command overrides, use -o KEY=VALUE.
- Example:
    gallery-dl -o extractor.sleep-request=2.0 -o downloader.rate=1M URL

9) Config levels: global, category, subcategory
-----------------------------------------------
You can set options at multiple levels:

Base/global extractor:
  extractor.filename

Per site/category:
  extractor.pixiv.filename

Per subcategory:
  extractor.pixiv.user.filename

Example:
  {
      "extractor": {
          "filename": "{id}.{extension}",
          "pixiv": {
              "directory": ["pixiv", "{user[id]}"],
              "filename": "{id}_p{num}.{extension}"
          },
          "twitter": {
              "directory": ["twitter", "{user[name]}"],
              "filename": "{tweet_id}_{num}.{extension}"
          }
      }
  }

10) Recommended presets
-----------------------
Safe start:
  - Use archive.
  - Use sleep-request.
  - Use cookies when a site requires login.
  - Start with 1 to 3 workers.
  - Run Command Preview before Start.

Debug:
  - Try -s, -K, -E, or -j.
  - Read the error log.
  - Check cookies/config/path.

11) Common failure causes
-------------------------
- URL is not supported by gallery-dl.
- Login-only pages are used without cookies.
- JSON config is invalid.
- Windows path contains forbidden characters.
- --download-archive is not used, so old files are checked again.
- Requests are too aggressive and trigger 429/rate limits.
"#;

/// Port of `gallery_dl_command_guide_text(language)`: Indonesian only when
/// `language` is exactly `"Indonesia"`; `None` (the Python default of the
/// widget's `help_language`) and every other value yield English.
pub fn gallery_dl_command_guide_text(language: Option<&str>) -> &'static str {
    match language {
        Some("Indonesia") => COMMAND_GUIDE_INDONESIAN,
        _ => COMMAND_GUIDE_ENGLISH,
    }
}

// ---------------------------------------------------------------------------
// `resume_unfinished_queue` (indices only)
// ---------------------------------------------------------------------------

/// Enabled job indices that are not done yet — the rows Resume queues
/// (`job.enabled and i not in self.done_indices`).
pub fn resume_unfinished_indices(
    jobs: &[DownloadJob],
    done_indices: &BTreeSet<usize>,
) -> Vec<usize> {
    jobs.iter()
        .enumerate()
        .filter(|(index, job)| job.enabled && !done_indices.contains(index))
        .map(|(index, _)| index)
        .collect()
}

// ---------------------------------------------------------------------------
// `set_compact_mode` / `toggle_compact_mode` values
// ---------------------------------------------------------------------------

/// Widget geometry values `set_compact_mode` applies (the widget calls
/// themselves are GUI, nanti).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactModeLayout {
    pub enabled: bool,
    pub subtitle_visible: bool,
    pub feature_hint_visible: bool,
    pub side_panel_min_width: u32,
    pub side_panel_max_width: u32,
    pub window_width: u32,
    pub window_height: u32,
}

/// Layout values for a compact/non-compact window: side panel
/// 330..=440px and 1080x700 when compact, 390..=520px and 1220x760
/// otherwise; subtitle and feature hint hidden while compact.
pub fn compact_mode_layout(enabled: bool) -> CompactModeLayout {
    CompactModeLayout {
        enabled,
        subtitle_visible: !enabled,
        feature_hint_visible: !enabled,
        side_panel_min_width: if enabled { 330 } else { 390 },
        side_panel_max_width: if enabled { 440 } else { 520 },
        window_width: if enabled { 1080 } else { 1220 },
        window_height: if enabled { 700 } else { 760 },
    }
}

/// `toggle_compact_mode` state flip.
pub fn toggled_compact_mode(current: bool) -> bool {
    !current
}

/// The `notify` message of `set_compact_mode`.
pub fn compact_mode_message(enabled: bool) -> String {
    format!(
        "Compact mode is now {}.",
        if enabled { "ON" } else { "OFF" }
    )
}

// ---------------------------------------------------------------------------
// Profile/snapshot file names (`save_project_profile` / snapshot export)
// ---------------------------------------------------------------------------

/// `f"profile_{timestamp_slug()}.json"` suggested save name.
pub fn profile_file_name(slug: &str) -> String {
    format!("profile_{slug}.json")
}

/// `f"settings_snapshot_{timestamp_slug()}.json"` suggested save name.
pub fn settings_snapshot_file_name(slug: &str) -> String {
    format!("settings_snapshot_{slug}.json")
}

// ---------------------------------------------------------------------------
// `write_history`
// ---------------------------------------------------------------------------

/// Format epoch seconds as `"%Y-%m-%d %H:%M:%S"` in UTC. Python uses
/// local time; like `gdl_core::timestamp_slug`, the Rust port formats UTC
/// so it needs no platform clock bindings.
pub fn format_timestamp_string(epoch_seconds: u64) -> String {
    let days = (epoch_seconds / 86_400) as i64;
    let remainder = epoch_seconds % 86_400;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    let hour = (remainder / 3600) as u32;
    let minute = (remainder % 3600 / 60) as u32;
    let second = (remainder % 60) as u32;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Current UTC timestamp string, as used for the history `time` field and
/// the profile `profile_saved_at` stamp.
pub fn timestamp_string_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_timestamp_string(seconds)
}

/// The record `write_history` builds for one finished job. Field names
/// mirror the Python dict keys; the caller maps them onto
/// `FeatureStore::record_history`'s JSON object (`time`, `status`,
/// `service`, `id`, `url`, `rc`, `error_type`, `downloaded`, `skipped`,
/// `message`). URLs and messages are already redacted.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryRecord {
    pub time: String,
    pub status: String,
    pub service: String,
    pub id: String,
    pub url: String,
    pub rc: Option<i32>,
    pub error_type: String,
    pub downloaded: usize,
    pub skipped: usize,
    pub message: String,
}

/// Build the history record for `jobs[idx]`/`result`, or `None` when the
/// index is out of range (Python returns silently, swallowing errors).
pub fn build_history_record(
    jobs: &[DownloadJob],
    idx: usize,
    result: &JobResult,
    time: &str,
) -> Option<HistoryRecord> {
    let job = jobs.get(idx)?;
    Some(HistoryRecord {
        time: time.to_owned(),
        status: result.status.clone(),
        service: job.service.clone(),
        id: job.ident.clone(),
        url: redact_sensitive_text(&job.url),
        rc: result.rc,
        error_type: classify_error(&result.message).to_owned(),
        downloaded: result.downloaded,
        skipped: result.skipped,
        message: redact_sensitive_text(&result.message),
    })
}

/// [`build_history_record`] stamped with the current time.
pub fn build_history_record_now(
    jobs: &[DownloadJob],
    idx: usize,
    result: &JobResult,
) -> Option<HistoryRecord> {
    build_history_record(jobs, idx, result, &timestamp_string_now())
}

// ---------------------------------------------------------------------------
// `notify_finished` message
// ---------------------------------------------------------------------------

/// Tray balloon text of `notify_finished`, localized.
pub fn finished_notification_message(indonesian: bool) -> &'static str {
    if indonesian {
        "Antrean download selesai."
    } else {
        "Download queue finished."
    }
}

// ---------------------------------------------------------------------------
// Shared small helpers (char-based slicing like Python)
// ---------------------------------------------------------------------------

/// First `n` Unicode chars of `text` (Python `text[:n]` semantics).
pub fn take_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn sorted_counts_lines(counts: &BTreeMap<String, usize>, limit: usize) -> Vec<String> {
    let mut entries: Vec<(&String, &usize)> = counts.iter().collect();
    entries.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    entries
        .into_iter()
        .take(limit)
        .map(|(name, count)| format!("- {name}: {count}"))
        .collect()
}

// ---------------------------------------------------------------------------
// `import_preview_dialog` message (suffix dispatch + counts + sample)
// ---------------------------------------------------------------------------

/// How an import source is read, from the file suffix (lower-cased),
/// as in `import_preview_dialog`/`dropEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSourceKind {
    Xlsx,
    Csv,
    Text,
}

/// Classify a path by extension: `.xlsx` / `.csv` / everything else.
pub fn import_source_kind(path: &Path) -> ImportSourceKind {
    let suffix = path.extension().map_or_else(String::new, |ext| {
        ext.to_string_lossy().to_ascii_lowercase()
    });
    match suffix.as_str() {
        "xlsx" => ImportSourceKind::Xlsx,
        "csv" => ImportSourceKind::Csv,
        _ => ImportSourceKind::Text,
    }
}

/// Maximum service lines shown in the import preview.
pub const IMPORT_PREVIEW_MAX_SERVICES: usize = 12;
/// Maximum sample rows shown in the import preview.
pub const IMPORT_PREVIEW_MAX_SAMPLE: usize = 8;
/// Per-row character cap of the redacted sample rows.
pub const IMPORT_PREVIEW_SAMPLE_CHARS: usize = 160;

/// Per-service job counts of the preview, sorted by `(-count, service)`.
pub fn import_preview_service_counts(jobs: &[DownloadJob]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for job in jobs {
        *counts.entry(job.service.clone()).or_insert(0) += 1;
    }
    let mut entries: Vec<(String, usize)> = counts.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
}

/// The preview body `import_preview_dialog` shows (file dialog and
/// message box are GUI, nanti). Sample rows are redacted and truncated
/// to [`IMPORT_PREVIEW_SAMPLE_CHARS`] chars.
pub fn import_preview_message(path: &str, jobs: &[DownloadJob]) -> String {
    let counts: BTreeMap<String, usize> = import_preview_service_counts(jobs).into_iter().collect();
    let service_lines = sorted_counts_lines(&counts, IMPORT_PREVIEW_MAX_SERVICES);
    let service_text = if service_lines.is_empty() {
        "-".to_owned()
    } else {
        service_lines.join("\n")
    };
    let sample_lines: Vec<String> = jobs
        .iter()
        .take(IMPORT_PREVIEW_MAX_SAMPLE)
        .enumerate()
        .map(|(index, job)| {
            format!(
                "{}. {}",
                index + 1,
                take_chars(
                    &redact_sensitive_text(&job.raw),
                    IMPORT_PREVIEW_SAMPLE_CHARS
                )
            )
        })
        .collect();
    let sample_text = if sample_lines.is_empty() {
        "-".to_owned()
    } else {
        sample_lines.join("\n")
    };
    format!(
        "File: {path}\nParsed jobs: {}\n\nServices:\n{service_text}\n\nSample rows:\n{sample_text}\n\nThis preview does not import or change your current queue.",
        jobs.len()
    )
}

// ---------------------------------------------------------------------------
// `open_service_policy_editor` save logic
// ---------------------------------------------------------------------------

/// Rows the policy editor table always shows at minimum.
pub const SERVICE_POLICY_EDITOR_MIN_ROWS: usize = 8;

/// Editor row count: `max(8, len(existing) + 4)` so a session/profile
/// with more than 8 services is never truncated on save.
pub fn service_policy_editor_row_count(existing_len: usize) -> usize {
    SERVICE_POLICY_EDITOR_MIN_ROWS.max(existing_len + 4)
}

/// One policy-table row as cell texts; `None` mirrors a missing
/// `QTableWidgetItem` (the Python code then uses per-column defaults).
#[derive(Clone, Copy, Debug, Default)]
pub struct PolicyEditorRow<'a> {
    pub service: Option<&'a str>,
    pub workers: Option<&'a str>,
    pub retries: Option<&'a str>,
    pub delay: Option<&'a str>,
}

/// Python `safe_int(value, default, minimum, maximum)`: parse failures
/// fall back to `default`, then the result is clamped to the bounds
/// (including a clamped default).
fn clamped_policy_int(value: Option<&str>, default: i64, minimum: i64, maximum: i64) -> i64 {
    gdl_core::safe_int(value, default, Some(minimum), Some(maximum))
}

/// `save_policy()`: build the service-policy dict from table rows —
/// service trimmed/lower-cased (empty rows skipped, later duplicates
/// win), workers `safe_int(text or 0, 0, 0, 32)`, retries
/// `safe_int(text or spin_retries, spin_retries, 0, 20)`, delay
/// `safe_int(text or 0, 0, 0, 3600)`.
pub fn save_service_policy_rows(
    rows: &[PolicyEditorRow<'_>],
    spin_retries: i64,
) -> BTreeMap<String, ServicePolicy> {
    let mut policy: BTreeMap<String, ServicePolicy> = BTreeMap::new();
    for row in rows {
        let service = row
            .service
            .map_or_else(String::new, |text| text.trim().to_lowercase());
        if service.is_empty() {
            continue;
        }
        let workers = clamped_policy_int(row.workers, 0, 0, 32);
        let retries = clamped_policy_int(row.retries, spin_retries, 0, 20);
        let delay = clamped_policy_int(row.delay, 0, 0, 3600);
        let mut entry = ServicePolicy::new();
        entry.insert("workers".to_owned(), workers);
        entry.insert("retries".to_owned(), retries);
        entry.insert("delay".to_owned(), delay);
        policy.insert(service, entry);
    }
    policy
}

/// Cell texts the editor pre-fills from an existing policy:
/// `workers` default 0, `retries` default the spin value, `delay` default 0.
pub fn policy_editor_cell_texts(
    policy: &ServicePolicy,
    spin_retries: i64,
) -> (String, String, String) {
    let get = |key: &str, fallback: i64| policy.get(key).copied().unwrap_or(fallback).to_string();
    (
        get("workers", 0),
        get("retries", spin_retries),
        get("delay", 0),
    )
}

// ---------------------------------------------------------------------------
// `open_retry_strategy_editor` names/defaults
// ---------------------------------------------------------------------------

/// Error-type checkboxes of the retry-strategy editor, in order.
pub const RETRY_STRATEGY_NAMES: [&str; 7] = [
    "network",
    "rate-limit",
    "unknown",
    "path",
    "config",
    "auth/cookies",
    "not-found",
];

/// Initial checked state in the editor: `bool(strategy.get(name, True))`.
pub fn retry_strategy_editor_checked(strategy: &BTreeMap<String, bool>, name: &str) -> bool {
    strategy.get(name).copied().unwrap_or(true)
}

/// Save the editor's checkbox state using the exact seven Python strategy keys.
pub fn save_strategy(checked: &BTreeMap<String, bool>) -> BTreeMap<String, bool> {
    RETRY_STRATEGY_NAMES
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                checked.get(*name).copied().unwrap_or(true),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// `group_queue_dialog` counts, message and sorting
// ---------------------------------------------------------------------------

fn grouped_counts<'a>(
    jobs: &'a [DownloadJob],
    key: impl Fn(&'a DownloadJob) -> String,
) -> Vec<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for job in jobs {
        *counts.entry(key(job)).or_insert(0) += 1;
    }
    sorted_counts_lines(&counts, usize::MAX)
}

/// The `group_queue_dialog` body text (dialog and sort buttons are GUI):
/// counts by service (`"-"` when unset) and by tag (`"untagged"` when
/// unset), each sorted by `(-count, name)`.
pub fn group_queue_message(jobs: &[DownloadJob]) -> String {
    let by_service = grouped_counts(jobs, |job| {
        if job.service.is_empty() {
            "-".to_owned()
        } else {
            job.service.clone()
        }
    });
    let by_tag = grouped_counts(jobs, |job| {
        if job.tag.is_empty() {
            "untagged".to_owned()
        } else {
            job.tag.clone()
        }
    });
    format!(
        "By service:\n{}\n\nBy tag:\n{}\n\nUse the buttons below for actual sorting.",
        by_service.join("\n"),
        by_tag.join("\n")
    )
}

/// `sort_key_service`: `(service or "-", tag or "", url)`.
pub fn sort_jobs_by_service(jobs: &mut [DownloadJob]) {
    jobs.sort_by(|a, b| {
        let service = |job: &DownloadJob| {
            if job.service.is_empty() {
                "-".to_owned()
            } else {
                job.service.clone()
            }
        };
        service(a)
            .cmp(&service(b))
            .then_with(|| a.tag.cmp(&b.tag))
            .then_with(|| a.url.cmp(&b.url))
    });
}

/// `sort_key_tag`: `(tag or "", service or "-", url)`.
pub fn sort_jobs_by_tag(jobs: &mut [DownloadJob]) {
    jobs.sort_by(|a, b| {
        let service = |job: &DownloadJob| {
            if job.service.is_empty() {
                "-".to_owned()
            } else {
                job.service.clone()
            }
        };
        a.tag
            .cmp(&b.tag)
            .then_with(|| service(a).cmp(&service(b)))
            .then_with(|| a.url.cmp(&b.url))
    });
}

// ---------------------------------------------------------------------------
// `dry_run_validator` message logic
// ---------------------------------------------------------------------------

/// Maximum problems listed in the dry-run message.
pub const DRY_RUN_MAX_ERRORS: usize = 80;
/// Maximum preview rows listed in the dry-run message.
pub const DRY_RUN_MAX_PREVIEWS: usize = 40;
/// Maximum argv tokens per preview row.
pub const DRY_RUN_PREVIEW_TOKENS: usize = 14;

/// Outcome of [`dry_run_validate`].
#[derive(Clone, Debug, PartialEq)]
pub struct DryRunReport {
    pub errors: Vec<String>,
    pub previews: Vec<String>,
    pub message: String,
}

/// The `dry_run_validator` message body for already-collected
/// errors/previews (account-config note appended when `has_account_config`).
pub fn dry_run_message(
    checked_rows: usize,
    errors: &[String],
    previews: &[String],
    has_account_config: bool,
) -> String {
    let mut msg = format!(
        "Checked rows: {checked_rows}\nProblems: {}\n\n",
        errors.len()
    );
    if !errors.is_empty() {
        let shown = errors
            .iter()
            .take(DRY_RUN_MAX_ERRORS)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        msg.push_str(&format!("Problems:\n{shown}\n\n"));
    }
    let shown_previews = previews
        .iter()
        .take(DRY_RUN_MAX_PREVIEWS)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    msg.push_str(&format!("Preview:\n{shown_previews}"));
    if has_account_config {
        msg.push_str("\n\nThe account config path shown is valid only while this preview is open.");
    }
    msg
}

/// Validate every job with a caller-supplied command builder (the Python
/// `DownloadWorker.build_command`, kept behind a closure so no worker
/// thread is needed). Mirrors the per-row logic: empty commands and
/// non-command rows without an `http(s)://`/`oauth:` URL are problems;
/// previews show the first [`DRY_RUN_PREVIEW_TOKENS`] redacted,
/// preview-quoted tokens; builder exceptions become redacted problems.
pub fn dry_run_validate<F>(
    jobs: &[DownloadJob],
    has_account_config: bool,
    build_command: F,
) -> DryRunReport
where
    F: Fn(&DownloadJob) -> Result<Vec<String>, String>,
{
    let mut errors: Vec<String> = Vec::new();
    let mut previews: Vec<String> = Vec::new();
    for (index, job) in jobs.iter().enumerate() {
        let row = index + 1;
        match build_command(job) {
            Ok(cmd) => {
                if cmd.is_empty() {
                    errors.push(format!("#{row}: empty command"));
                }
                if !job.is_command
                    && !job.url.starts_with("http://")
                    && !job.url.starts_with("https://")
                    && !job.url.starts_with("oauth:")
                {
                    errors.push(format!("#{row}: no HTTP/HTTPS URL detected"));
                }
                let redacted = redact_sensitive_argv(&cmd);
                let preview = redacted
                    .iter()
                    .take(DRY_RUN_PREVIEW_TOKENS)
                    .map(|token| quote_arg_for_preview(token))
                    .collect::<Vec<_>>()
                    .join(" ");
                previews.push(format!("#{row}: {preview}"));
            }
            Err(exc) => {
                errors.push(format!("#{row}: {}", redact_sensitive_text(&exc)));
            }
        }
    }
    let message = dry_run_message(jobs.len(), &errors, &previews, has_account_config);
    DryRunReport {
        errors,
        previews,
        message,
    }
}

// ---------------------------------------------------------------------------
// `apply_output_folder_by_tag` rewrite
// ---------------------------------------------------------------------------

/// Rewrite `jobs` so tagged rows without a destination get
/// `base/<tag>` as `-d` destination, re-emitting `# tag` headers and
/// `#@notes` lines (including the bare `#` reset before untagged rows).
/// Returns the candidate database text and the number of changed rows.
/// The Python confirmation prompt and editor swap are GUI, nanti.
pub fn apply_output_folder_by_tag(jobs: &[DownloadJob], base: &Path) -> (String, usize) {
    let mut new_lines: Vec<String> = Vec::new();
    let mut changed = 0usize;
    let mut last_tag = String::new();
    for job in jobs {
        if job.tag != last_tag {
            new_lines.push(if job.tag.is_empty() {
                "#".to_owned()
            } else {
                format!("# {}", job.tag)
            });
            last_tag = job.tag.clone();
        }
        if !job.notes.is_empty() {
            let notes = job.notes.split_whitespace().collect::<Vec<_>>().join(" ");
            new_lines.push(format!("#@notes {notes}"));
        }
        if job.dest != "-" || job.tag.trim().is_empty() {
            new_lines.push(job.raw.clone());
            continue;
        }
        let dest = base
            .join(safe_filename(job.tag.trim()))
            .to_string_lossy()
            .into_owned();
        new_lines.push(command_with_destination(job, &dest));
        changed += 1;
    }
    (new_lines.join("\n"), changed)
}

/// [`apply_output_folder_by_tag`] plus the Python reparse guard: the
/// candidate must survive `parse_text_database` before it is offered.
pub fn output_folder_by_tag_candidate(
    jobs: &[DownloadJob],
    base: &Path,
) -> Result<(String, usize), String> {
    let (candidate, changed) = apply_output_folder_by_tag(jobs, base);
    parse_text_database(&candidate)?;
    Ok((candidate, changed))
}

// ---------------------------------------------------------------------------
// `archive_path_assistant`
// ---------------------------------------------------------------------------

/// Default archive path: `Path(output or "./downloads").expanduser() /
/// "gallery-dl-archive.sqlite3"` (`safe_expand_path` in the Rust port).
pub fn archive_default_path(output_text: &str) -> PathBuf {
    let source = if output_text.trim().is_empty() {
        "./downloads"
    } else {
        output_text.trim()
    };
    safe_expand_path(source).join("gallery-dl-archive.sqlite3")
}

/// The clipboard/scroll-message snippet of `archive_path_assistant`. The
/// path is JSON-escaped with Python's default `json.dumps`
/// (`ensure_ascii=True`) and preview-quoted in the command example.
pub fn archive_assistant_snippet(path: &str) -> String {
    format!(
        "Config snippet:\n{{\n  \"extractor\": {{\n    \"archive\": {}\n  }}\n}}\n\nCommand option example:\ngallery-dl --download-archive {} <URL>\n\nNote: this is gallery-dl's own archive database. It prevents already-downloaded items from being downloaded again.",
        json_escape(path, true),
        quote_arg_for_preview(path)
    )
}

/// Snippet plus the "\n\nCopied to clipboard." suffix shown by the dialog.
pub fn archive_assistant_message(path: &str) -> String {
    format!(
        "{}\n\nCopied to clipboard.",
        archive_assistant_snippet(path)
    )
}

// ---------------------------------------------------------------------------
// `dropEvent` text combining (drag events themselves: GUI, nanti)
// ---------------------------------------------------------------------------

/// Concatenate dropped file texts the way `dropEvent` does: each text
/// stripped, empty texts dropped, joined with a bare `#` tag reset so a
/// sticky tag from one file cannot leak into the next.
pub fn combine_dropped_database_texts(texts: &[String]) -> String {
    texts
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n#\n")
}

/// The loaded-file label of `dropEvent`: first file name, plus
/// ` (+N more)` when several files were dropped.
pub fn dropped_files_label(paths: &[PathBuf]) -> String {
    let Some(first) = paths.first() else {
        return String::new();
    };
    let mut label = first.file_name().map_or_else(
        || first.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    if paths.len() > 1 {
        label.push_str(&format!(" (+{} more)", paths.len() - 1));
    }
    label
}

// ---------------------------------------------------------------------------
// `closeEvent` leftover set (shutdown sequence itself: GUI, nanti)
// ---------------------------------------------------------------------------

/// Running indices never processed in the current run
/// (`set(running) - set(_processed_in_run)`), sorted; `closeEvent`
/// finalizes these as stopped before closing.
pub fn unfinished_after_close(
    running_indices: &BTreeSet<usize>,
    processed_in_run: &BTreeSet<usize>,
) -> Vec<usize> {
    running_indices
        .difference(processed_in_run)
        .copied()
        .collect()
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    #[test]
    fn guide_texts_match_python_ast_strings_when_python_is_available() {
        use std::process::Command;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../old")
            .canonicalize();
        let Ok(root) = root else { return };
        let source = root.join("gallery_dl_app/advanced_tools.py");
        let script = "import ast,json,pathlib,sys\np=pathlib.Path(sys.argv[1])\nt=ast.parse(p.read_text(encoding='utf-8'))\nc=next(n for n in t.body if isinstance(n,ast.ClassDef) and n.name=='AdvancedToolsMixin')\nf=next(n for n in c.body if isinstance(n,ast.FunctionDef) and n.name=='gallery_dl_command_guide_text')\nid=f.body[1].body[0].value.value\nen=f.body[2].value.value\nprint(json.dumps([id,en],ensure_ascii=False))\n";
        let output = Command::new("python")
            .args(["-I", "-c", script])
            .arg(source)
            .output();
        let Ok(output) = output else { return };
        if !output.status.success() {
            return;
        }
        let Ok(pair) = serde_json::from_slice::<Vec<String>>(&output.stdout) else {
            panic!("Python guide extraction did not return JSON");
        };
        assert_eq!(
            pair.as_slice(),
            [COMMAND_GUIDE_INDONESIAN, COMMAND_GUIDE_ENGLISH]
        );
    }
    use std::collections::BTreeSet;

    fn job(raw: &str, url: &str) -> DownloadJob {
        let mut job = DownloadJob::new(raw, false, url);
        job.raw = raw.to_owned();
        job
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "gdl_adv_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn preset_key_maps_indonesian_labels() {
        assert_eq!(preset_key("Mode lambat aman"), "Safe slow mode");
        assert_eq!(preset_key("Safe slow mode"), "Safe slow mode");
        assert_eq!(preset_key("Download dasar"), "Basic download");
        assert_eq!(preset_key("tidak dikenal"), "tidak dikenal");
        assert_eq!(PRESET_ITEMS_EN.len(), PRESET_ITEMS_ID.len());
    }

    #[test]
    fn cookies_key_maps_indonesian_labels() {
        assert_eq!(cookies_browser_key("tidak ada"), "none");
        assert_eq!(
            cookies_browser_key("pakai pilihan GUI"),
            "use GUI selection"
        );
        assert_eq!(cookies_browser_key("firefox"), "firefox");
        assert_eq!(cookies_browser_key("custom"), "custom");
    }

    #[test]
    fn add_opt_trims_and_skips_empty() {
        let mut parts = vec!["gallery-dl".to_owned()];
        add_opt(&mut parts, "-d", "  ");
        add_opt(&mut parts, "-d", " out ");
        assert_eq!(
            parts,
            vec!["gallery-dl".to_owned(), "-d".to_owned(), "out".to_owned()]
        );
    }

    #[test]
    fn add_many_o_options_splits_on_semicolons_and_newlines() {
        let mut parts = Vec::new();
        add_many_o_options(&mut parts, "a=1; b=2\n\nc=3 ;");
        assert_eq!(
            parts,
            vec![
                "-o".to_owned(),
                "a=1".to_owned(),
                "-o".to_owned(),
                "b=2".to_owned(),
                "-o".to_owned(),
                "c=3".to_owned()
            ]
        );
        let mut empty = Vec::new();
        add_many_o_options(&mut empty, "  ");
        assert!(empty.is_empty());
    }

    #[test]
    fn builder_parts_assemble_in_python_order() {
        let mut fields = CommandBuilderFields::default();
        fields.url = " https://example.com/a ".to_owned();
        fields.dest = "out".to_owned();
        fields.sleep_429 = "60-300".to_owned();
        fields.retries = 3;
        fields.timeout = 30;
        fields.cookies_browser = "firefox".to_owned();
        fields.option_kv = "extractor.sleep=2; browser=firefox".to_owned();
        fields.simulate = true;
        fields.extra = "--write-pages".to_owned();
        let ctx = BuilderContext {
            config_path: Some("cfg.json"),
            config_is_file: true,
            gui_cookies_browser: "chrome",
        };
        fields.use_config = true;
        let parts = fields.parts(&ctx);
        assert_eq!(parts[0], "gallery-dl");
        assert_eq!(parts[1], "--config");
        assert_eq!(parts[2], "cfg.json");
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["-d".to_owned(), "out".to_owned()])
        );
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["-o".to_owned(), "sleep-429=60-300".to_owned()])
        );
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["-R".to_owned(), "3".to_owned()])
        );
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["--cookies-from-browser".to_owned(), "firefox".to_owned()])
        );
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["-o".to_owned(), "extractor.sleep=2".to_owned()])
        );
        assert!(parts.contains(&"-s".to_owned()));
        assert!(parts.contains(&"--write-pages".to_owned()));
        assert_eq!(
            parts.last().map(String::as_str),
            Some("https://example.com/a")
        );
        let joined = fields.command(&ctx);
        assert!(joined.starts_with("gallery-dl --config"));
        assert!(joined.contains("https://example.com/a"));
    }

    #[test]
    fn builder_parts_skip_missing_config_and_gui_selection() {
        let mut fields = CommandBuilderFields::default();
        fields.url = "https://example.com/a".to_owned();
        fields.use_config = true;
        let missing = BuilderContext {
            config_path: Some("cfg.json"),
            config_is_file: false,
            gui_cookies_browser: "chrome",
        };
        assert!(!fields.parts(&missing).contains(&"--config".to_owned()));
        fields.cookies_browser = "pakai pilihan GUI".to_owned();
        let ctx = BuilderContext {
            config_path: None,
            config_is_file: false,
            gui_cookies_browser: "Chrome",
        };
        let parts = fields.parts(&ctx);
        assert!(
            parts
                .windows(2)
                .any(|w| w == ["--cookies-from-browser".to_owned(), "chrome".to_owned()])
        );
        fields.cookies_browser = "tidak ada".to_owned();
        assert!(
            !fields
                .parts(&ctx)
                .contains(&"--cookies-from-browser".to_owned())
        );
    }

    #[test]
    fn builder_row_sanitizes_spreadsheet_cells() {
        let mut fields = CommandBuilderFields::default();
        fields.url = "=cmd".to_owned();
        fields.tag = "tag".to_owned();
        let ctx = BuilderContext::default();
        let row = fields.row(&ctx);
        assert_eq!(row.url, "'=cmd");
        assert_eq!(row.destination, "");
        assert_eq!(row.enabled, "true");
        assert_eq!(row.tag, "tag");
        assert_eq!(BUILDER_DATABASE_HEADERS[6], "command");
    }

    #[test]
    fn builder_url_classification_matches_ensure_url() {
        assert_eq!(classify_builder_url("  "), BuilderUrlCheck::Empty);
        assert_eq!(
            classify_builder_url("https://a\nb"),
            BuilderUrlCheck::Multiline
        );
        assert_eq!(
            classify_builder_url("-g https://a"),
            BuilderUrlCheck::OptionFlag
        );
        assert_eq!(
            classify_builder_url("https://a b"),
            BuilderUrlCheck::Whitespace
        );
        assert_eq!(
            classify_builder_url("example.com/a"),
            BuilderUrlCheck::Unusual
        );
        assert_eq!(
            classify_builder_url("https://example.com/a"),
            BuilderUrlCheck::Ok
        );
        assert_eq!(classify_builder_url("pixiv:https://x"), BuilderUrlCheck::Ok);
        assert_eq!(classify_builder_url("r:https://x"), BuilderUrlCheck::Ok);
        assert_eq!(
            classify_builder_url("oauth:pixiv"),
            BuilderUrlCheck::Unusual
        );
        assert_eq!(
            builder_url_error(BuilderUrlCheck::Empty, true),
            Some("URL wajib diisi.")
        );
        assert_eq!(
            builder_url_error(BuilderUrlCheck::OptionFlag, false),
            Some("URL cannot start with an option flag.")
        );
        assert!(builder_url_prompt(BuilderUrlCheck::Whitespace, false).is_some());
        assert!(builder_url_prompt(BuilderUrlCheck::Ok, true).is_none());
    }

    #[test]
    fn builder_preview_warnings_cover_all_rules() {
        let mut fields = CommandBuilderFields::default();
        fields.dest = "out".to_owned();
        fields.exact_dir = "exact".to_owned();
        fields.get_urls = true;
        fields.zip = true;
        fields.cbz = true;
        fields.quiet = true;
        fields.verbose = true;
        fields.print_format = "{id}".to_owned();
        let warnings = builder_preview_warnings(&fields, false);
        assert_eq!(warnings.len(), 6);
        assert_eq!(warnings[0], "URL is still empty.");
        let indonesian = builder_preview_warning_text(&fields, true);
        assert!(indonesian.starts_with("[WARNING] URL masih kosong."));
        assert!(indonesian.contains("[WARNING] --zip dan --cbz"));
        let clean = CommandBuilderFields {
            url: "https://example.com".to_owned(),
            ..CommandBuilderFields::default()
        };
        assert!(builder_preview_warnings(&clean, false).is_empty());
        assert_eq!(builder_preview_warning_text(&clean, false), "");
    }

    #[test]
    fn apply_preset_clears_options_but_keeps_url_and_dest() {
        let mut fields = CommandBuilderFields::default();
        fields.url = "https://example.com/a".to_owned();
        fields.dest = "keep".to_owned();
        fields.tag = "keep-tag".to_owned();
        fields.range = "9-9".to_owned();
        fields.cookies_browser = "chrome".to_owned();
        fields.verbose = true;
        let ctx = PresetContext {
            app_dir: Path::new("app"),
            output_text: "out",
            spin_retries: 2,
            gui_cookies_current_text: "none",
            indonesian: false,
        };
        apply_legacy_preset(&mut fields, "Mode lambat aman", &ctx);
        assert_eq!(fields.url, "https://example.com/a");
        assert_eq!(fields.dest, "keep");
        assert_eq!(fields.tag, "keep-tag");
        assert_eq!(fields.range, "");
        assert_eq!(fields.sleep, "2.0-5.0");
        assert_eq!(fields.sleep_request, "1.0");
        assert_eq!(fields.sleep_429, "60-300");
        assert_eq!(fields.retries, 4);
        assert_eq!(fields.cookies_browser, "none");
        assert!(!fields.verbose);
    }

    #[test]
    fn apply_preset_cautious_and_browser_modes() {
        let mut fields = CommandBuilderFields::default();
        let ctx = PresetContext {
            app_dir: Path::new("app"),
            output_text: "",
            spin_retries: 1,
            gui_cookies_current_text: "firefox",
            indonesian: true,
        };
        apply_legacy_preset(&mut fields, "HypnoHub cautious mode", &ctx);
        assert!(fields.url.starts_with("https://hypnohub.net/"));
        assert_eq!(fields.retries, 6);
        assert!(fields.windows_names && fields.no_input);
        assert_eq!(fields.filename, "{id}_{md5}.{extension}");
        apply_legacy_preset(&mut fields, "Pakai cookies browser", &ctx);
        assert_eq!(fields.cookies_browser, "pakai pilihan GUI");
        apply_legacy_preset(&mut fields, "Download ke folder terpilih", &ctx);
        assert_eq!(fields.dest, "./downloads");
        let en_ctx = PresetContext {
            gui_cookies_current_text: "none",
            ..ctx
        };
        apply_legacy_preset(&mut fields, "Use browser cookies", &en_ctx);
        assert_eq!(fields.cookies_browser, "firefox");
    }

    #[test]
    fn txt_and_csv_appends_match_python_layout() {
        assert_eq!(builder_txt_append_chunk(false, "", "cmd"), "cmd\n");
        assert_eq!(builder_txt_append_chunk(true, " t ", "cmd"), "\n# t\ncmd\n");
        let row = BuilderRow {
            url: "https://example.com/a".to_owned(),
            destination: String::new(),
            extra_args: String::new(),
            enabled: "true".to_owned(),
            tag: "t,1".to_owned(),
            notes: String::new(),
            command: "gallery-dl https://example.com/a".to_owned(),
        };
        let text = builder_csv_append_text(&row, true);
        assert!(text.starts_with("url,destination,extra_args,enabled,tag,notes,command\r\n"));
        assert!(text.contains("\"t,1\""));
        assert!(text.ends_with("\r\n"));

        let dir = temp_dir("append");
        let txt_path = dir.join("db.txt");
        append_builder_txt(&txt_path, "tag", "cmd1").expect("txt append");
        append_builder_txt(&txt_path, "", "cmd2").expect("txt append 2");
        assert_eq!(
            std::fs::read_to_string(&txt_path).expect("read txt"),
            "# tag\ncmd1\n\ncmd2\n"
        );
        let csv_path = dir.join("db.csv");
        append_builder_csv(&csv_path, &row).expect("csv append");
        append_builder_csv(&csv_path, &row).expect("csv append 2");
        let csv_text = std::fs::read_to_string(&csv_path).expect("read csv");
        assert!(csv_text.starts_with('\u{feff}'));
        assert_eq!(csv_text.matches("url,destination").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_template_safe_default_is_byte_exact() {
        let text =
            gallery_dl_config_template_text(Path::new("app"), "out", 0, "none", "Safe default");
        let expected = r##"{
    "extractor": {
        "base-directory": "out",
        "directory": [
            "{category}",
            "{subcategory}",
            "{user[id]|username|author|id}"
        ],
        "filename": "{id}_{filename}.{extension}",
        "archive": "app/gallery-dl-archive.sqlite3",
        "skip": "abort:3",
        "retries": 4,
        "timeout": 30.0,
        "sleep-request": "1.0-2.0",
        "sleep-429": "120-600",
        "path-restrict": "auto",
        "path-replace": "_",
        "path-strip": "auto"
    },
    "downloader": {
        "part": true,
        "mtime": true,
        "retries": 4,
        "timeout": 30.0,
        "rate": null
    },
    "output": {
        "progress": true,
        "log": "[{name}][{levelname}] {message}",
        "errorfile": "app/gallery-dl-errors.txt",
        "unsupportedfile": "app/gallery-dl-unsupported.txt"
    }
}"##;
        assert_eq!(text, expected);
    }

    #[test]
    fn config_template_presets_branch_in_python_order() {
        let app = Path::new("app");
        // archive wins over rate (elif chain).
        let archive = gallery_dl_config_template_text(app, "out", 9, "chrome", "Archive rate");
        assert!(archive.contains("\"archive-event\": \"file\""));
        assert!(archive.contains("\"skip\": \"abort:5\""));
        assert!(!archive.contains("retry-codes"));
        assert!(archive.contains("\"retries\": 9"));
        // cookies: none/empty fall back to firefox.
        let cookies = gallery_dl_config_template_text(app, "out", 0, "none", "Cookies");
        assert!(cookies.contains("\"cookies\": [\n            \"firefox\"\n        ]"));
        assert!(cookies.contains("\"parent-session\": true"));
        let chrome = gallery_dl_config_template_text(app, "out", 0, " Chrome ", "cookies");
        assert!(chrome.contains("\"chrome\""));
        // rate preset.
        let rate = gallery_dl_config_template_text(app, "out", 0, "none", "Rate-limit friendly");
        assert!(rate.contains("\"sleep-429\": \"120-900\""));
        assert!(rate.contains("\"rate\": \"800k-2M\""));
        assert!(rate.contains("429"));
        // windows + metadata + site override + debug spot checks.
        let windows = gallery_dl_config_template_text(app, "out", 0, "none", "Windows safe");
        assert!(windows.contains("\"path-restrict\": \"windows\""));
        assert!(windows.contains("{id}_{title|filename}.{extension}"));
        let metadata = gallery_dl_config_template_text(app, "out", 0, "none", "Metadata");
        assert!(metadata.contains("\"num-to-str\": false"));
        let sites = gallery_dl_config_template_text(app, "out", 0, "none", "Site Override");
        assert!(sites.contains("\"pixiv\""));
        assert!(sites.contains("pixiv.sqlite3"));
        let debug = gallery_dl_config_template_text(app, "out", 7, "none", "Debug");
        assert!(debug.contains("\"mode\": \"terminal\""));
        assert!(debug.contains("\"logfile\": \"app/gallery-dl-debug.log\""));
        assert!(debug.contains("\"write-pages\": true"));
        // Empty preset falls back to "Safe default" (no branch keys).
        let plain = gallery_dl_config_template_text(app, "", 0, "none", "");
        assert!(plain.contains("\"base-directory\": \"./downloads\""));
        assert!(!plain.contains("archive-event"));
    }

    #[test]
    fn config_template_default_path_and_write() {
        let app = Path::new("app");
        assert_eq!(
            config_template_default_path(None, None, app),
            Path::new("app/gallery-dl-config-template.json")
        );
        assert_eq!(
            config_template_default_path(Some(""), Some("det.json"), app),
            safe_expand_path("det.json")
        );
        assert_eq!(
            config_template_default_path(Some("mine.json"), Some("det.json"), app),
            safe_expand_path("mine.json")
        );
        let dir = temp_dir("template");
        let path = dir.join("nested").join("tpl.json");
        write_config_template(&path, app, "out", 0, "none").expect("write template");
        let written = std::fs::read_to_string(&path).expect("read template");
        assert!(written.ends_with('\n'));
        assert!(written.contains("\"base-directory\": \"out\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guide_texts_match_python_contract() {
        let en = gallery_dl_command_guide_text(Some("English"));
        for unsupported in [
            "--date-after",
            "--date-before",
            "--post-range",
            "--child-range",
            "--tags-whitelist",
            "--tags-blacklist",
        ] {
            assert!(
                !en.contains(unsupported),
                "English guide must not mention {unsupported}"
            );
        }
        assert!(en.contains("-o date-min=2026-01-01"));
        assert!(en.contains("--range 1-20"));
        assert!(en.starts_with("Complete gallery-dl Builder Guide"));
        assert_eq!(gallery_dl_command_guide_text(None), en);
        assert_eq!(gallery_dl_command_guide_text(Some("Français")), en);
        let id = gallery_dl_command_guide_text(Some("Indonesia"));
        assert!(id.starts_with("Panduan Lengkap Builder gallery-dl"));
        assert!(id.contains("--download-archive"));
        assert_ne!(id, en);
    }

    #[test]
    fn resume_indices_skip_done_and_disabled() {
        let mut jobs = vec![
            job("https://a", "https://a"),
            job("https://b", "https://b"),
            job("https://c", "https://c"),
        ];
        jobs[1].enabled = false;
        let done: BTreeSet<usize> = BTreeSet::from([0]);
        assert_eq!(resume_unfinished_indices(&jobs, &done), vec![2]);
    }

    #[test]
    fn compact_layout_and_message_values() {
        let compact = compact_mode_layout(true);
        assert_eq!(compact.side_panel_min_width, 330);
        assert_eq!(compact.side_panel_max_width, 440);
        assert_eq!((compact.window_width, compact.window_height), (1080, 700));
        assert!(!compact.subtitle_visible && !compact.feature_hint_visible);
        let normal = compact_mode_layout(false);
        assert_eq!(
            (normal.side_panel_min_width, normal.side_panel_max_width),
            (390, 520)
        );
        assert_eq!((normal.window_width, normal.window_height), (1220, 760));
        assert!(toggled_compact_mode(false));
        assert_eq!(compact_mode_message(true), "Compact mode is now ON.");
        assert_eq!(compact_mode_message(false), "Compact mode is now OFF.");
        assert_eq!(
            profile_file_name("20260101_120000"),
            "profile_20260101_120000.json"
        );
        assert_eq!(
            settings_snapshot_file_name("20260101_120000"),
            "settings_snapshot_20260101_120000.json"
        );
        assert_eq!(
            finished_notification_message(true),
            "Antrean download selesai."
        );
        assert_eq!(
            finished_notification_message(false),
            "Download queue finished."
        );
    }

    #[test]
    fn history_record_redacts_and_classifies() {
        let mut jobs = vec![job(
            "https://example.com/a",
            "https://example.com/a?--password=x",
        )];
        jobs[0].service = "pixiv".to_owned();
        jobs[0].ident = "42".to_owned();
        let mut result = JobResult::new(0, "failed");
        result.rc = Some(1);
        result.downloaded = 3;
        result.skipped = 1;
        result.message = "HTTP 429 --password secret-value".to_owned();
        let record =
            build_history_record(&jobs, 0, &result, "2026-01-01 00:00:00").expect("record");
        assert_eq!(record.service, "pixiv");
        assert_eq!(record.id, "42");
        assert_eq!(record.error_type, "rate-limit");
        assert_eq!(record.rc, Some(1));
        assert_eq!(record.downloaded, 3);
        assert!(!record.message.contains("secret-value"));
        assert!(record.message.contains("***REDACTED***"));
        assert!(build_history_record(&jobs, 5, &result, "t").is_none());
        assert_eq!(format_timestamp_string(0), "1970-01-01 00:00:00");
        assert_eq!(
            format_timestamp_string(1_700_000_000),
            "2023-11-14 22:13:20"
        );
        assert!(build_history_record_now(&jobs, 0, &result).is_some());
    }

    #[test]
    fn import_kind_and_preview_message() {
        assert_eq!(
            import_source_kind(Path::new("a.XLSX")),
            ImportSourceKind::Xlsx
        );
        assert_eq!(
            import_source_kind(Path::new("a.csv")),
            ImportSourceKind::Csv
        );
        assert_eq!(
            import_source_kind(Path::new("a.txt")),
            ImportSourceKind::Text
        );
        assert_eq!(
            import_source_kind(Path::new("noext")),
            ImportSourceKind::Text
        );
        let mut jobs = Vec::new();
        for (service, count) in [("pixiv", 2), ("danbooru", 1), ("b", 1)] {
            for i in 0..count {
                let mut j = job("https://x", "https://x");
                j.service = service.to_owned();
                j.raw = format!("https://x/{service}/{i} --password pw{i}");
                jobs.push(j);
            }
        }
        let counts = import_preview_service_counts(&jobs);
        assert_eq!(counts[0], ("pixiv".to_owned(), 2));
        assert_eq!(counts[1], ("b".to_owned(), 1));
        let message = import_preview_message("db.txt", &jobs);
        assert!(message.starts_with("File: db.txt\nParsed jobs: 4\n\nServices:\n- pixiv: 2\n"));
        assert!(message.contains("1. https://x/pixiv/0"));
        assert!(!message.contains("--password pw0"));
        assert!(message.ends_with("This preview does not import or change your current queue."));
        let empty = import_preview_message("none.txt", &[]);
        assert!(empty.contains("Services:\n-\n\nSample rows:\n-"));
    }

    #[test]
    fn service_policy_save_logic_matches_editor() {
        assert_eq!(service_policy_editor_row_count(0), 8);
        assert_eq!(service_policy_editor_row_count(5), 9);
        assert_eq!(service_policy_editor_row_count(20), 24);
        let rows = [
            PolicyEditorRow {
                service: Some(" Pixiv "),
                workers: Some("99"),
                retries: None,
                delay: Some("abc"),
            },
            PolicyEditorRow {
                service: Some(""),
                workers: Some("1"),
                retries: Some("1"),
                delay: Some("1"),
            },
            PolicyEditorRow {
                service: None,
                workers: None,
                retries: None,
                delay: None,
            },
            PolicyEditorRow {
                service: Some("PIXIV"),
                workers: Some("2"),
                retries: Some("99"),
                delay: Some("3601"),
            },
            PolicyEditorRow {
                service: Some("danbooru"),
                workers: None,
                retries: Some(""),
                delay: None,
            },
        ];
        let policy = save_service_policy_rows(&rows, 25);
        assert_eq!(policy.len(), 2);
        let pixiv = policy.get("pixiv").expect("pixiv policy");
        // Later duplicate row wins.
        assert_eq!(pixiv.get("workers"), Some(&2));
        assert_eq!(pixiv.get("retries"), Some(&20));
        assert_eq!(pixiv.get("delay"), Some(&3600));
        let danbooru = policy.get("danbooru").expect("danbooru policy");
        assert_eq!(danbooru.get("workers"), Some(&0));
        // Empty text falls back to the spin value, then clamps to 20.
        assert_eq!(danbooru.get("retries"), Some(&20));
        assert_eq!(danbooru.get("delay"), Some(&0));
        let python_numbers = save_service_policy_rows(
            &[PolicyEditorRow {
                service: Some("big"),
                workers: Some("1_0"),
                retries: Some("9999999999999999999999"),
                delay: Some("9999999999999999999999"),
            }],
            0,
        );
        let big = python_numbers.get("big").expect("big policy");
        assert_eq!(big.get("workers"), Some(&10));
        assert_eq!(big.get("retries"), Some(&20));
        assert_eq!(big.get("delay"), Some(&3600));
        let mut existing = ServicePolicy::new();
        existing.insert("workers".to_owned(), 3);
        assert_eq!(
            policy_editor_cell_texts(&existing, 7),
            ("3".to_owned(), "7".to_owned(), "0".to_owned())
        );
    }

    #[test]
    fn retry_strategy_editor_defaults_to_checked() {
        assert_eq!(RETRY_STRATEGY_NAMES.len(), 7);
        let mut strategy = BTreeMap::new();
        strategy.insert("network".to_owned(), false);
        assert!(!retry_strategy_editor_checked(&strategy, "network"));
        assert!(retry_strategy_editor_checked(&strategy, "config"));
        assert!(retry_strategy_editor_checked(&strategy, "auth/cookies"));
        let saved = save_strategy(&strategy);
        assert_eq!(saved.get("network"), Some(&false));
        assert_eq!(saved.get("config"), Some(&true));
    }

    #[test]
    fn group_message_and_sorting_match_dialog_logic() {
        let mut a = job("https://b/2", "https://b/2");
        a.service = "danbooru".to_owned();
        a.tag = "t2".to_owned();
        let mut b = job("https://a/1", "https://a/1");
        b.service = "pixiv".to_owned();
        let mut c = job("https://a/0", "https://a/0");
        c.service = String::new();
        c.tag = "t1".to_owned();
        let jobs = vec![a.clone(), b.clone(), c.clone()];
        let message = group_queue_message(&jobs);
        assert!(message.starts_with("By service:\n- -: 1\n- danbooru: 1\n- pixiv: 1\n"));
        assert!(message.contains("\n\nBy tag:\n- t1: 1\n- t2: 1\n- untagged: 1\n"));
        assert!(message.ends_with("\n\nUse the buttons below for actual sorting."));

        let mut by_service = jobs.clone();
        sort_jobs_by_service(&mut by_service);
        assert_eq!(by_service[0].url, "https://a/0");
        assert_eq!(by_service[2].url, "https://a/1");

        let mut longest = vec![b.clone(), a.clone()];
        longest[0].url = "https://z".to_owned();
        longest[1].url = "https://y".to_owned();
        sort_jobs_by_tag(&mut longest);
        // Empty tag sorts before "t2".
        assert_eq!(longest[0].url, "https://z");
    }

    #[test]
    fn dry_run_validate_collects_errors_previews_and_redacts() {
        let mut plain = job("notaurl", "notaurl");
        plain.service = "-".to_owned();
        let commandless = job("https://example.com/b", "https://example.com/b");
        let oauth = job("gallery-dl oauth:pixiv", "oauth:pixiv");
        oauth_is_command(&oauth);
        let failing = job("https://example.com/d", "https://example.com/d");
        let jobs = vec![
            job("https://example.com/a", "https://example.com/a"),
            plain,
            commandless,
            oauth,
            failing,
        ];
        let report = dry_run_validate(&jobs, true, |job| {
            if job.raw.contains("/d") {
                return Err("boom --password pw".to_owned());
            }
            if job.url.contains("/b") {
                return Ok(Vec::new());
            }
            Ok(vec![
                "gallery-dl".to_owned(),
                "--password".to_owned(),
                "pw".to_owned(),
                job.url.clone(),
            ])
        });
        assert!(
            report
                .errors
                .iter()
                .any(|e| e == "#2: no HTTP/HTTPS URL detected")
        );
        assert!(report.errors.iter().any(|e| e == "#3: empty command"));
        assert!(report.errors.iter().any(|e| e.starts_with("#5: boom")));
        assert!(!report.errors.join("\n").contains("pw"));
        assert!(!report.message.contains("\"pw\""));
        assert!(report.message.contains("Checked rows: 5\nProblems: 3\n\n"));
        assert!(
            report
                .message
                .contains("Problems:\n#2: no HTTP/HTTPS URL detected")
        );
        assert!(
            report
                .previews
                .iter()
                .any(|p| p.starts_with("#1: gallery-dl"))
        );
        assert!(
            report
                .previews
                .iter()
                .any(|p| p.starts_with("#4: gallery-dl"))
        );
        assert!(
            report.message.ends_with(
                "The account config path shown is valid only while this preview is open."
            )
        );
        // Message caps errors at 80 / previews at 40.
        let many_errors: Vec<String> = (0..90).map(|i| format!("e{i}")).collect();
        let many_previews: Vec<String> = (0..50).map(|i| format!("p{i}")).collect();
        let capped = dry_run_message(90, &many_errors, &many_previews, false);
        assert!(capped.contains("e79"));
        assert!(!capped.contains("e80"));
        assert!(capped.contains("p39"));
        assert!(!capped.contains("p40"));
    }

    fn oauth_is_command(job: &DownloadJob) -> bool {
        job.is_command
    }

    #[test]
    fn output_folder_by_tag_rewrites_and_resets() {
        let mut tagged = job("https://example.com/a", "https://example.com/a");
        tagged.tag = "Creator A".to_owned();
        let mut untagged = job("https://example.com/b", "https://example.com/b");
        untagged.tag = String::new();
        let mut with_dest = job("https://example.com/c -d fixed", "https://example.com/c");
        with_dest.tag = "Creator A".to_owned();
        with_dest.dest = "fixed".to_owned();
        let mut noted = job("https://example.com/d", "https://example.com/d");
        noted.tag = "Creator A".to_owned();
        noted.notes = "  hello   world ".to_owned();
        let jobs = vec![tagged, untagged, with_dest, noted];
        let (candidate, changed) = apply_output_folder_by_tag(&jobs, Path::new("base"));
        assert_eq!(changed, 2);
        assert!(candidate.starts_with("# Creator A\n"));
        assert!(candidate.contains("#@notes hello world"));
        assert_eq!(candidate.matches("\n#\n").count(), 1);
        let (validated, changed2) =
            output_folder_by_tag_candidate(&jobs, Path::new("base")).expect("valid");
        assert_eq!(validated, candidate);
        assert_eq!(changed2, 2);
        assert_eq!(parse_text_database(&candidate).expect("reparse").len(), 4);
    }

    #[test]
    fn archive_snippet_and_default_path() {
        let path = archive_default_path("");
        assert!(path.ends_with("gallery-dl-archive.sqlite3"));
        let snippet = archive_assistant_snippet("D:\\rips\\a.sqlite3");
        assert!(snippet.contains("\"archive\": \"D:\\\\rips\\\\a.sqlite3\""));
        assert!(snippet.contains("gallery-dl --download-archive"));
        assert!(snippet.contains("<URL>"));
        assert!(archive_assistant_message("x.db").ends_with("Copied to clipboard."));
        let uni = archive_assistant_snippet("café.db");
        assert!(uni.contains("caf\\u00e9.db"));
    }

    #[test]
    fn dropped_texts_combine_with_tag_reset() {
        let texts = vec![
            "# tag\nhttps://a".to_owned(),
            "   ".to_owned(),
            "https://b".to_owned(),
        ];
        assert_eq!(
            combine_dropped_database_texts(&texts),
            "# tag\nhttps://a\n#\nhttps://b"
        );
        let paths = vec![
            PathBuf::from("a.txt"),
            PathBuf::from("b.csv"),
            PathBuf::from("c.xlsx"),
        ];
        assert_eq!(dropped_files_label(&paths), "a.txt (+2 more)");
        assert_eq!(dropped_files_label(&paths[..1]), "a.txt");
        assert_eq!(dropped_files_label(&[]), "");
    }

    #[test]
    fn unfinished_after_close_is_running_minus_processed() {
        let running: BTreeSet<usize> = BTreeSet::from([0, 1, 2, 3]);
        let processed: BTreeSet<usize> = BTreeSet::from([1, 3]);
        assert_eq!(unfinished_after_close(&running, &processed), vec![0, 2]);
    }

    #[test]
    fn json_escape_ascii_and_raw_modes() {
        assert_eq!(json_escape("a\"b\\c\n", false), "\"a\\\"b\\\\c\\n\"");
        assert_eq!(json_escape("café", false), "\"café\"");
        assert_eq!(json_escape("café", true), "\"caf\\u00e9\"");
        assert_eq!(json_escape("\u{1f600}", true), "\"\\ud83d\\ude00\"");
    }

    #[test]
    fn take_chars_counts_unicode_scalars() {
        assert_eq!(take_chars("héllo", 2), "hé");
        assert_eq!(take_chars("abc", 10), "abc");
    }
}
