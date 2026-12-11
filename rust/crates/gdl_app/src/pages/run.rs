//! Run page: run-control controller arms (Start/Pause/Cancel/Stop/Retry),
//! output-folder chooser, templates/import-preview and session/profile
//! save-load actions.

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
            let target = if is_profile {
                app_dir.join("profiles").join("project-profile.json")
            } else {
                app_dir.join("session.json")
            };
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Session"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "load-session" | "load-profile" => {
            let is_profile = action == "load-profile";
            let target = if is_profile {
                app_dir.join("profiles").join("project-profile.json")
            } else {
                app_dir.join("session.json")
            };
            spawn_and_post(
                window,
                app_arc,
                move || {
                    std::fs::read_to_string(&target)
                        .ok()
                        .map(|text| (target.clone(), text))
                },
                |window, app, result| {
                    let Some((path, text)) = result else {
                        app.controller
                            .append_log("[session] no saved session found.");
                        return;
                    };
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
        })
    };
    let _ = window;
    serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".to_owned())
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
    app.controller.rebuild_from_text();
}
