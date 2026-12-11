//! Run page: run-control controller arms (Start/Pause/Cancel/Stop/Retry),
//! output-folder chooser, templates/import-preview and session/profile
//! save-load actions.

use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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
            spawn_and_post(
                window,
                app_arc,
                move || rfd::FileDialog::new().pick_folder(),
                |window, app, picked| {
                    if let Some(path) = picked {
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
                    let picked = rfd::FileDialog::new()
                        .add_filter("Gallery-dl databases", &["txt", "csv", "xlsx", "tsv"])
                        .set_directory(&start_dir)
                        .pick_file()?;
                    let text = gdl_queue::read_import_as_commands(&picked).ok()?;
                    let redacted = gdl_core::redact_sensitive_text(&text);
                    let preview: Vec<&str> = redacted.lines().take(20).collect();
                    Some((
                        picked.display().to_string(),
                        preview.join("\n"),
                        redacted.lines().count(),
                    ))
                },
                |window, app, result| {
                    if let Some((path, preview, count)) = result {
                        app.controller.append_log(&format!(
                            "[import-preview] {path} ({count} lines, not imported)"
                        ));
                        window.set_message_title("Import Preview".into());
                        window.set_message_text(
                            format!("{path}\n{count} line(s):\n\n{preview}").into(),
                        );
                        window.set_show_message(true);
                    }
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
            if let Ok(app) = app_arc.lock()
                && app.controller.active_workers > 0
            {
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
            let start_dir = if is_profile && app_dir.join("profiles").is_dir() {
                app_dir.join("profiles")
            } else {
                app_dir.clone()
            };
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .set_directory(&start_dir)
                        .pick_file()?;
                    std::fs::read_to_string(&picked)
                        .ok()
                        .map(|text| (picked, text))
                },
                |window, app, result| {
                    let Some((path, text)) = result else {
                        return;
                    };
                    if app.controller.active_workers > 0 {
                        app.controller.append_log("[session] load cancelled because a run started while the dialog was open.");
                        return;
                    }
                    apply_session_json(window, app, &text);
                    app.controller
                        .append_log(&format!("[session] loaded: {}", path.display()));
                    app.models_dirty = true;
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
    let settings = {
        let Ok(app) = app_arc.lock() else {
            return "{}".to_owned();
        };
        serde_json::json!({
            "schema": 4,
            "commands": app.controller.editor_text,
            "output_dir": app.controller.output_dir,
            "gdl_cmd": app.controller.gdl_cmd,
            "config_path": app.controller.config_path,
            "workers": app.controller.worker_count_setting,
            "cookies": app.controller.cookies_browser,
            "retries": app.controller.retries_setting,
            "delay_minutes": app.controller.delay_minutes,
            "compress": app.controller.compress_enabled,
            "archive_format": app.controller.archive_format,
            "convert_webp": app.controller.convert_webp,
            "audit_mode": app.controller.audit_mode,
            "help_language": app.controller.help_language,
            "current_file": app.controller.current_file,
            "service_policy": app.controller.service_policy,
            "retry_strategy": app.controller.retry_strategy,
            "active_account_profile_id": app.active_account_profile_id,
            "compact_mode": window.get_compact_mode(),
            // Python `session_data` writes the theme name ("dark"/"light"),
            // so autosaves stay interchangeable between the two apps.
            "theme": if window.global::<crate::app::Theme>().get_dark() {
                "dark"
            } else {
                "light"
            },
        })
    };
    let _ = window;
    serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".to_owned())
}

pub(crate) fn autosave_full_session(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let Some(path) = gdl_queue::QueueController::default_autosave_path() else {
        return;
    };
    let text = session_json(window, app_arc, false);
    let _ = gdl_core::atomic_write_text(path, &text);
}

pub(crate) fn apply_session_json(window: &AppWindow, app: &mut App, text: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        app.controller.append_log("[session] invalid session file.");
        return;
    };
    let get_string = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
    if let Some(commands) = get_string("commands") {
        app.controller.editor_text = commands.to_owned();
        window.set_commands_text(commands.into());
    }
    if let Some(output) = get_string("output_dir") {
        app.controller.output_dir = output.to_owned();
        window.set_output_dir_text(output.into());
    }
    if let Some(gdl) = get_string("gdl_cmd") {
        app.controller.gdl_cmd = gdl.to_owned();
        window.set_gdl_cmd_text(gdl.into());
    }
    if let Some(config) = get_string("config_path") {
        app.controller.config_path = Some(config.to_owned());
        window.set_config_path_text(config.into());
    }
    if let Some(current_file) = get_string("current_file") {
        app.controller.current_file = Some(current_file.to_owned());
    }
    if let Some(language) = get_string("help_language") {
        app.controller.help_language = language.to_owned();
        window.set_indonesian(language.eq_ignore_ascii_case("Indonesia"));
    }
    if let Some(workers) = value.get("workers").and_then(serde_json::Value::as_i64) {
        let workers = workers.clamp(1, 32);
        app.controller.worker_count_setting = workers as usize;
        window.set_workers_value(workers as i32);
        log::sync_log_filter_items(window, workers as usize);
    }
    if let Some(cookies) = get_string("cookies") {
        app.controller.cookies_browser = cookies.to_owned();
        window.set_cookies_value(cookies.into());
    }
    if let Some(retries) = value.get("retries").and_then(serde_json::Value::as_i64) {
        app.controller.retries_setting = retries;
        window.set_retries_value(retries as i32);
    }
    if let Some(delay) = value
        .get("delay_minutes")
        .and_then(serde_json::Value::as_i64)
    {
        app.controller.delay_minutes = delay;
        window.set_delay_value(delay as i32);
    }
    if let Some(compress) = value.get("compress").and_then(serde_json::Value::as_bool) {
        app.controller.compress_enabled = compress;
        window.set_compress_checked(compress);
    }
    if let Some(format) = get_string("archive_format") {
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
    if let Some(theme) = value.get("theme")
        && let Some(dark) = theme_dark_from_session_value(theme)
    {
        window.global::<crate::app::Theme>().set_dark(dark);
        app.controller.dark_theme_enabled = dark;
    }
    if let Some(id) = value
        .get("active_account_profile_id")
        .and_then(serde_json::Value::as_i64)
    {
        app.active_account_profile_id = Some(id);
    }
    if let Some(policy) = value
        .get("service_policy")
        .and_then(serde_json::Value::as_object)
        && let Ok(parsed) = serde_json::from_value(serde_json::Value::Object(policy.clone()))
    {
        app.controller.service_policy = parsed;
    }
    if let Some(strategy) = value
        .get("retry_strategy")
        .and_then(serde_json::Value::as_object)
        && let Ok(parsed) = serde_json::from_value(serde_json::Value::Object(strategy.clone()))
    {
        app.controller.retry_strategy = parsed;
    }
    app.controller.rebuild_from_text();
}

#[cfg(test)]
mod tests {
    use super::theme_dark_from_session_value;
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
}
