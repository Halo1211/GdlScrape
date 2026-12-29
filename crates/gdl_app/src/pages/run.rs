//! Run page: run-control controller arms (Start/Pause/Cancel/Stop/Retry),
//! output-folder chooser, templates/import-preview and session/profile
//! save-load actions.

use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::{OnceLock, mpsc};

enum SessionWrite {
    Write(String),
    Flush(String, mpsc::Sender<bool>),
}

fn session_writer() -> Option<&'static mpsc::SyncSender<SessionWrite>> {
    static WRITER: OnceLock<Option<mpsc::SyncSender<SessionWrite>>> = OnceLock::new();
    WRITER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel::<SessionWrite>(1);
            std::thread::Builder::new()
                .name("session-autosave".to_owned())
                .spawn(move || {
                    let mut saved = None;
                    while let Ok(request) = receiver.recv() {
                        let (text, done) = match request {
                            SessionWrite::Write(text) => (text, None),
                            SessionWrite::Flush(text, done) => (text, Some(done)),
                        };
                        let mut written = false;
                        if let Some(path) = gdl_queue::QueueController::default_autosave_path() {
                            let unchanged = saved.as_deref() == Some(text.as_str());
                            // A Flush must hit the disk; a periodic Write may
                            // skip identical content unless the file vanished.
                            if (done.is_some() || !unchanged || !path.exists())
                                && gdl_core::atomic_write_text(&path, &text).is_ok()
                            {
                                saved = Some(text);
                                written = true;
                            }
                        }
                        if let Some(done) = done {
                            // Report the real outcome: the caller only falls
                            // back to a direct write when this is false.
                            let _ = done.send(written);
                        }
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

use crate::app::AppWindow;
use crate::app::{
    ActionSnapshot, App, show_report_messages, spawn_and_post, write_text_and_report,
};
use crate::pages::log;

pub(crate) fn run_controller_action(
    _window: &AppWindow,
    app: &mut App,
    action: &str,
    _snapshot: &ActionSnapshot,
) {
    match action {
        "download" => {
            app.controller.start_download();
        }
        "pause" => {
            let _label = app.controller.toggle_pause();
        }
        "cancel-row" => {
            let _ = app.controller.cancel_selected();
        }
        "retry" => {
            let _ = app.controller.retry_failed();
        }
        "stop" => {
            let _ = app.controller.stop_download();
        }
        _ => {}
    }
}

pub(crate) fn handle_run_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    app_dir: PathBuf,
) -> bool {
    match action {
        "choose-output" => {
            let original = window.get_output_dir_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || rfd::FileDialog::new().pick_folder(),
                move |window, app, picked| {
                    if let Some(path) = picked {
                        if window.get_output_dir_text().as_str() != original {
                            app.controller.append_log("[destination] skipped file selection because the output folder changed.");
                            return;
                        }
                        let text = path.display().to_string();
                        app.controller.output_dir = text.clone();
                        window.set_output_dir_text(text.into());
                        app.controller
                            .append_log("[destination] output folder changed.");
                    }
                },
            );
        }
        "templates" => {
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::export_template_pack(&app_dir.join("templates")),
                |window, app, result| match result {
                    Ok(message) => show_report_messages(window, app, &[message]),
                    Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "import-preview" => {
            let start_dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let Some(picked) = rfd::FileDialog::new()
                        .add_filter("Gallery-dl databases", &["txt", "csv", "xlsx", "tsv"])
                        .set_directory(&start_dir)
                        .pick_file()
                    else {
                        return Ok::<_, String>(None);
                    };
                    let text = gdl_queue::read_import_as_commands(&picked)?;
                    let redacted = gdl_core::redact_sensitive_text(&text);
                    let preview: Vec<&str> = redacted.lines().take(20).collect();
                    Ok(Some((
                        picked.display().to_string(),
                        preview.join("\n"),
                        redacted.lines().count(),
                    )))
                },
                |window, app, result| match result {
                    Ok(Some((path, preview, count))) => {
                        app.controller.append_log(&format!(
                            "[import-preview] {path} ({count} lines, not imported)"
                        ));
                        window.set_message_title("Import Preview".into());
                        window.set_message_text(
                            format!("{path}\n{count} line(s):\n\n{preview}").into(),
                        );
                        window.set_show_message(true);
                    }
                    Ok(None) => {}
                    Err(error) => show_report_messages(
                        window,
                        app,
                        &[gdl_reports::ReportMessage::error("Import Preview", error)],
                    ),
                },
            );
        }
        "save-session" | "save-profile" => {
            let is_profile = action == "save-profile";
            let text = session_json(window, app_arc, is_profile);
            let suggested = if is_profile {
                app_dir.join("profiles").join(format!(
                    "profile-{}.json",
                    crate::pages::tools::timestamp_slug_now()
                ))
            } else {
                app_dir.join("session.json")
            };
            let directory = suggested
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| app_dir.clone());
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let _ = std::fs::create_dir_all(&directory);
                    let target = rfd::FileDialog::new()
                        .set_directory(&directory)
                        .set_file_name(
                            suggested
                                .file_name()
                                .and_then(|v| v.to_str())
                                .unwrap_or("session.json"),
                        )
                        .save_file();
                    target
                        .map(|path| {
                            write_text_and_report(
                                &path,
                                &text,
                                if is_profile { "Profile" } else { "Session" },
                            )
                        })
                        .unwrap_or_default()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "load-session" | "load-profile" => {
            let is_profile = action == "load-profile";
            let Ok(app) = app_arc.lock() else { return true };
            if app.controller.is_busy() {
                window.set_message_title(if app.controller.ui_is_indonesian() {
                    "Muat sesi".into()
                } else {
                    "Load session".into()
                });
                window.set_message_text(if app.controller.ui_is_indonesian() {
                    "Hentikan unduhan saat ini sebelum memuat sesi.".into()
                } else {
                    "Stop the current download before loading a session.".into()
                });
                window.set_show_message(true);
                return true;
            }
            let original = session_state(window, &app);
            drop(app);
            let start_dir = if is_profile && app_dir.join("profiles").is_dir() {
                app_dir.join("profiles")
            } else {
                app_dir.clone()
            };
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let Some(picked) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .set_directory(&start_dir)
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    gdl_core::read_text_safely(&picked).map(|text| Some((picked, text)))
                },
                move |window, app, result| {
                    let (path, text) = match result {
                        Ok(Some(picked)) => picked,
                        Ok(None) => return,
                        Err(error) => {
                            show_report_messages(
                                window,
                                app,
                                &[gdl_reports::ReportMessage::error("Load session", error)],
                            );
                            return;
                        }
                    };
                    if app.controller.is_busy() || session_state(window, app) != original {
                        show_report_messages(
                            window,
                            app,
                            &[gdl_reports::ReportMessage::info(
                                "Load session",
                                "The queue or settings changed while the file was opening. Open the file again to load it.",
                            )],
                        );
                        return;
                    }
                    if apply_session_json(window, app, &text) {
                        app.controller
                            .append_log(&format!("[session] loaded: {}", path.display()));
                        app.models_dirty = true;
                    } else {
                        show_report_messages(
                            window,
                            app,
                            &[gdl_reports::ReportMessage::error(
                                "Load session",
                                "Invalid session file.",
                            )],
                        );
                    }
                },
            );
        }
        "settings-snapshot" => {
            let text = session_json(window, app_arc, false);
            let target = app_dir.join("settings-snapshot.json");
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Settings Snapshot"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        _ => return false,
    }
    true
}

/// Interpret a saved session `theme` value.  Python's `session_data`
/// (`system_tools.py`) writes the theme name `"dark"`/`"light"` — the
/// canonical format, also written by `session_json` here — and the
/// Indonesian header labels are accepted too.  Earlier Rust autosaves
/// wrote a bool from `dark_theme_enabled`, whose pre-fix default was
/// `false` and which the old theme toggle never synced; a legacy bool
/// `false` is therefore not reliable evidence of a Light choice (it made
/// fresh installs reopen Light), so only bool `true` is honoured and
/// `false` keeps the current theme.  Anything unrecognised returns `None`
/// and the caller keeps the current theme (Dark by default, like Python
/// `window.py` / `application.py`).
pub(crate) fn theme_dark_from_session_value(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(true) => Some(true),
        serde_json::Value::Bool(false) => None,
        serde_json::Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "dark" | "gelap" => Some(true),
            "light" | "terang" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn session_json(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    _is_profile: bool,
) -> String {
    let Ok(app) = app_arc.lock() else {
        return "{}".to_owned();
    };
    let mut settings = session_state(window, &app);
    let (commands, command) = persisted_session_secrets(
        settings["commands"].as_str().unwrap_or_default(),
        settings["gdl_cmd"].as_str().unwrap_or_default(),
    );
    settings["commands"] = commands.into();
    settings["gdl_cmd"] = command.into();
    serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".to_owned())
}

fn session_state(window: &AppWindow, app: &App) -> serde_json::Value {
    let editor = window.get_commands_text();
    let commands = app
        .controller
        .scheduled_queue_restore
        .as_deref()
        .unwrap_or(editor.as_str());
    let archive = window.get_archive_value();
    serde_json::json!({
        "schema": 4,
        "commands": commands,
        "output_dir": window.get_output_dir_text().as_str(),
        "gdl_cmd": window.get_gdl_cmd_text().as_str(),
        "config_path": window.get_config_path_text().as_str(),
        "workers": window.get_workers_value(),
        "cookies": window.get_cookies_value().as_str(),
        "retries": window.get_retries_value(),
        "delay_minutes": window.get_delay_value(),
        "compress": window.get_compress_checked(),
        "archive": archive.as_str(),
        "archive_format": archive.as_str(),
        "convert_webp": window.get_webp_checked(),
        "audit_mode": app.controller.audit_mode,
        "help_language": app.controller.help_language,
        "current_file": app.controller.current_file,
        "service_policy": app.controller.service_policy,
        "retry_strategy": app.controller.retry_strategy,
        "active_account_profile_id": app.active_account_profile_id,
        "compact_mode": window.get_compact_mode(),
        "close_to_tray": window.get_manage_close_to_tray(),
        "clipboard_inbox_enabled": app.clipboard_inbox.enabled,
        "clipboard_allowed_hosts": app.clipboard_inbox.allowed_hosts,
        // Python `session_data` writes the theme name ("dark"/"light"),
        // so autosaves stay interchangeable between the two apps.
        "theme": if window.global::<crate::app::Theme>().get_dark() {
            "dark"
        } else {
            "light"
        },
    })
}

pub(crate) fn persisted_session_secrets(commands: &str, gdl_cmd: &str) -> (String, String) {
    let safe_commands = gdl_core::redact_sensitive_database_text(commands);
    let safe_gdl_cmd = if gdl_core::redact_sensitive_text(gdl_cmd) == gdl_cmd {
        gdl_cmd.to_owned()
    } else {
        String::new()
    };
    (safe_commands, safe_gdl_cmd)
}

fn validate_session_commands(commands: &str) -> Result<(), String> {
    gdl_core::parse_text_database(commands).map(|_| ())
}

fn validate_session_value(value: &serde_json::Value) -> Result<(), String> {
    if !value.is_object()
        || ["commands", "gdl_cmd", "config_path", "output_dir"]
            .iter()
            .any(|key| {
                value
                    .get(*key)
                    .is_some_and(|item| !item.is_null() && !item.is_string())
            })
    {
        return Err("invalid session field types".to_owned());
    }
    if let Some(commands) = value.get("commands").and_then(serde_json::Value::as_str) {
        validate_session_commands(commands)?;
    }
    Ok(())
}

fn session_safe_int(value: &serde_json::Value, default: i64, minimum: i64, maximum: i64) -> i64 {
    let default = default.clamp(minimum, maximum);
    let text = match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(
            number
                .as_i64()
                .or_else(|| number.as_f64().map(|number| number as i64))
                .unwrap_or(default)
                .to_string(),
        ),
        serde_json::Value::Bool(value) => Some(if *value { "1" } else { "0" }.to_owned()),
        _ => None,
    };
    gdl_core::safe_int(text.as_deref(), default, Some(minimum), Some(maximum))
}

fn valid_saved_executable(command: &str) -> bool {
    gdl_core::command_executable_available(Some(command))
}

fn accept_saved_executable(command: &str, executable_exists: bool) -> bool {
    let command = command.trim();
    !command.is_empty()
        && !command.contains(gdl_core::REDACTED)
        && gdl_core::redact_sensitive_text(command) == command
        && executable_exists
}

fn archive_format_from_session(value: &serde_json::Value) -> Option<&str> {
    ["archive", "archive_format"]
        .into_iter()
        .filter_map(|key| value.get(key)?.as_str())
        .find(|format| ["zip", "7z", "tar"].contains(format))
}

pub(crate) fn autosave_full_session(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    if let Some(writer) = session_writer() {
        let text = session_json(window, app_arc, false);
        let _ = writer.try_send(SessionWrite::Write(text));
    }
}

pub(crate) fn autosave_full_session_sync(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let text = session_json(window, app_arc, false);
    let (done_tx, done_rx) = mpsc::channel();
    if let Some(writer) = session_writer()
        && writer
            .send(SessionWrite::Flush(text.clone(), done_tx))
            .is_ok()
        && done_rx.recv().unwrap_or(false)
    {
        return;
    }
    if let Some(path) = gdl_queue::QueueController::default_autosave_path() {
        let _ = gdl_core::atomic_write_text(path, &text);
    }
}

pub(crate) fn apply_session_json(window: &AppWindow, app: &mut App, text: &str) -> bool {
    if app.controller.is_busy() {
        return false;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        app.controller.append_log("[session] invalid session file.");
        return false;
    };
    if let Err(error) = validate_session_value(&value) {
        app.controller.append_log(&format!("[session] {error}."));
        return false;
    }
    let get_string = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
    if let Some(commands) = get_string("commands") {
        if !app.controller.replace_editor_text(commands.to_owned()) {
            return false;
        }
        window.set_commands_text(commands.into());
    }
    if let Some(output) = get_string("output_dir") {
        app.controller.output_dir = output.to_owned();
        window.set_output_dir_text(output.into());
    }
    if let Some(gdl) = get_string("gdl_cmd") {
        let gdl = gdl.trim();
        if accept_saved_executable(gdl, valid_saved_executable(gdl)) {
            app.controller.gdl_cmd = gdl.to_owned();
            window.set_gdl_cmd_text(gdl.into());
        }
    }
    if let Some(config) = value.get("config_path") {
        let path = config.as_str().filter(|path| !path.is_empty());
        app.controller.config_path = path.map(str::to_owned);
        window.set_config_path_text(path.unwrap_or_default().into());
    }
    if let Some(current_file) = value.get("current_file") {
        app.controller.current_file = current_file.as_str().map(str::to_owned);
    }
    if let Some(language) = get_string("help_language") {
        let indonesian = language.eq_ignore_ascii_case("Indonesia");
        crate::app::apply_language(window, app, indonesian);
    }
    if let Some(workers_value) = value.get("workers") {
        let workers = session_safe_int(
            workers_value,
            app.controller.worker_count_setting as i64,
            1,
            32,
        );
        app.controller.worker_count_setting = workers as usize;
        window.set_workers_value(workers as i32);
        log::sync_log_filter_items(window, app);
    }
    if let Some(cookies) = get_string("cookies")
        && [
            "none", "chrome", "firefox", "edge", "brave", "chromium", "opera",
        ]
        .contains(&cookies)
    {
        app.controller.cookies_browser = cookies.to_owned();
        window.set_cookies_value(cookies.into());
    }
    if let Some(retries_value) = value.get("retries") {
        let retries = session_safe_int(retries_value, app.controller.retries_setting, 0, 20);
        app.controller.retries_setting = retries;
        window.set_retries_value(retries as i32);
    }
    if let Some(delay_value) = value.get("delay_minutes") {
        let delay = session_safe_int(delay_value, app.controller.delay_minutes, 0, 1440);
        app.controller.delay_minutes = delay;
        window.set_delay_value(delay as i32);
    }
    if let Some(compress) = value.get("compress").and_then(serde_json::Value::as_bool) {
        app.controller.compress_enabled = compress;
        window.set_compress_checked(compress);
    }
    if let Some(format) = archive_format_from_session(&value) {
        app.controller.archive_format = format.to_owned();
        window.set_archive_value(format.into());
    }
    if let Some(webp) = value
        .get("convert_webp")
        .and_then(serde_json::Value::as_bool)
    {
        app.controller.convert_webp = webp;
        window.set_webp_checked(webp);
    }
    if let Some(audit) = value.get("audit_mode").and_then(serde_json::Value::as_bool) {
        app.controller.audit_mode = audit;
        window.set_audit_on(audit);
    }
    if let Some(compact) = value
        .get("compact_mode")
        .and_then(serde_json::Value::as_bool)
    {
        window.set_compact_mode(compact);
    }
    if let Some(close_to_tray) = value
        .get("close_to_tray")
        .and_then(serde_json::Value::as_bool)
    {
        window.set_manage_close_to_tray(close_to_tray);
    }
    if let Some(enabled) = value
        .get("clipboard_inbox_enabled")
        .and_then(serde_json::Value::as_bool)
    {
        app.clipboard_inbox.enabled = enabled;
        window.set_manage_inbox_enabled(enabled);
    }
    if let Some(hosts) = value
        .get("clipboard_allowed_hosts")
        .and_then(serde_json::Value::as_str)
    {
        app.clipboard_inbox.allowed_hosts = hosts.to_owned();
        window.set_manage_inbox_allowed_hosts(hosts.into());
    }
    app.clipboard_inbox.reset();
    if let Some(theme) = value.get("theme")
        && let Some(dark) = theme_dark_from_session_value(theme)
    {
        window.global::<crate::app::Theme>().set_dark(dark);
        app.controller.dark_theme_enabled = dark;
    }
    if let Some(id) = value.get("active_account_profile_id") {
        let id = session_safe_int(id, 0, 0, i64::MAX);
        app.active_account_profile_id = (id > 0).then_some(id);
        app.controller.active_account_profile_id = app.active_account_profile_id;
    }
    if let Some(policy) = value
        .get("service_policy")
        .filter(|policy| policy.is_object())
    {
        app.controller.service_policy = gdl_core::sanitize_service_policy(policy);
    }
    if let Some(strategy) = value
        .get("retry_strategy")
        .and_then(serde_json::Value::as_object)
    {
        let mut normalized = gdl_queue::default_retry_strategy();
        for (key, value) in strategy {
            if let (Some(target), Some(value)) = (normalized.get_mut(key), value.as_bool()) {
                *target = value;
            }
        }
        app.controller.retry_strategy = normalized;
    }
    app.controller.refresh_env();
    app.sync_account_context();
    true
}

#[cfg(test)]
mod tests {
    use super::{
        accept_saved_executable, archive_format_from_session, persisted_session_secrets,
        session_safe_int, theme_dark_from_session_value, valid_saved_executable,
        validate_session_commands, validate_session_value,
    };
    use serde_json::json;

    #[test]
    fn saved_theme_accepts_python_names() {
        assert_eq!(
            theme_dark_from_session_value(&json!("dark")),
            Some(true),
            "Python default theme name"
        );
        assert_eq!(theme_dark_from_session_value(&json!("light")), Some(false));
        assert_eq!(
            theme_dark_from_session_value(&json!(" Light ")),
            Some(false),
            "names are trimmed and case-insensitive"
        );
        assert_eq!(theme_dark_from_session_value(&json!("GELAP")), Some(true));
        assert_eq!(
            theme_dark_from_session_value(&json!("Terang")),
            Some(false),
            "Indonesian header labels"
        );
    }

    #[test]
    fn saved_theme_ignores_legacy_rust_bool_false() {
        // Pre-fix Rust autosaves wrote `dark_theme_enabled`, which
        // defaulted to false without ever being synced from the window —
        // honouring it reopened fresh installs in Light.  Bool true maps
        // to the Dark default either way.
        assert_eq!(theme_dark_from_session_value(&json!(true)), Some(true));
        assert_eq!(theme_dark_from_session_value(&json!(false)), None);
    }

    #[test]
    fn saved_theme_rejects_unknown_values() {
        assert_eq!(theme_dark_from_session_value(&json!("system")), None);
        assert_eq!(theme_dark_from_session_value(&json!("")), None);
        assert_eq!(theme_dark_from_session_value(&json!(1)), None);
        assert_eq!(theme_dark_from_session_value(&json!(null)), None);
        assert_eq!(theme_dark_from_session_value(&json!(["dark"])), None);
    }

    #[test]
    fn session_persistence_redacts_commands_and_discards_secret_executable_text() {
        let (commands, gdl_cmd) = persisted_session_secrets(
            "gallery-dl --password hunter2 https://example.com/a",
            "gallery-dl -o password=hunter2",
        );
        assert!(!commands.contains("hunter2"));
        assert!(commands.contains(gdl_core::REDACTED));
        assert!(gdl_cmd.is_empty());
        assert_eq!(
            persisted_session_secrets("https://example.com", "gallery-dl").1,
            "gallery-dl"
        );
    }

    #[test]
    fn session_commands_are_validated_before_the_restore_mutates_state() {
        let oversized = "x".repeat(gdl_core::MAX_COMMAND_LINE_CHARS + 1);
        assert!(validate_session_commands(&oversized).is_err());
        assert!(validate_session_commands("https://example.com/a").is_ok());
        assert!(validate_session_value(&json!({"commands": 42})).is_err());
        assert!(validate_session_value(&json!({"commands": "https://example.com/a"})).is_ok());
        let saved = gdl_tools::system_tools::session_data(
            "https://example.com/a",
            "gallery-dl",
            None,
            "downloads",
        );
        assert!(validate_session_value(&saved).is_ok());
    }

    #[test]
    fn session_restore_keeps_the_current_executable_for_blank_or_unsafe_values() {
        assert!(!accept_saved_executable("", true));
        assert!(!accept_saved_executable("***REDACTED***", true));
        assert!(!accept_saved_executable(
            "gallery-dl --password hunter2",
            true
        ));
        assert!(accept_saved_executable("gallery-dl", true));
    }

    #[test]
    fn saved_executable_accepts_an_absolute_path_with_launcher_arguments() {
        let exe = std::env::current_exe().expect("test executable");
        let command = format!(
            "{} -m gallery_dl",
            gdl_core::quote_arg_for_preview(&exe.to_string_lossy())
        );
        assert!(valid_saved_executable(&command));
        assert!(!valid_saved_executable(
            "definitely-missing-test-launcher -m gallery_dl"
        ));
    }

    #[test]
    fn session_archive_schema_accepts_python_archive_key() {
        assert_eq!(
            archive_format_from_session(&json!({"archive": "7z"})),
            Some("7z")
        );
        assert_eq!(
            archive_format_from_session(&json!({"archive_format": "tar"})),
            Some("tar")
        );
        assert_eq!(
            archive_format_from_session(&json!({"archive": "rar"})),
            None
        );
        assert_eq!(
            archive_format_from_session(&json!({"archive": null, "archive_format": "7z"})),
            Some("7z")
        );
    }

    #[test]
    fn session_normalization_clamps_and_filters_python_compatible_values() {
        assert_eq!(session_safe_int(&json!(-1), 0, 0, 20), 0);
        assert_eq!(session_safe_int(&json!("9999"), 0, 0, 1440), 1440);
        assert_eq!(session_safe_int(&json!("bad"), 0, 1, 32), 1);
        assert_eq!(
            gdl_core::sanitize_service_policy(
                &json!({"site": {"workers": 999, "retries": -4, "delay": 9000}})
            )["site"]["workers"],
            32
        );
    }
}
