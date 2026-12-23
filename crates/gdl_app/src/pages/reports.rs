//! Reports page helpers: import preview, settings snapshot export, finished
//! notification text, and close/drag-drop support logic.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::app::AppWindow;
use crate::app::{ActionSnapshot, App, exports_dir, format_utc_timestamp, refresh, spawn_and_post};

/// Build a human-readable import preview message (no queue mutation).
pub(crate) fn import_preview_text(path: &str, text: &str) -> String {
    let jobs = match gdl_core::parse_text_database(text) {
        Ok(jobs) => jobs,
        Err(error) => return format!("File: {path}\nParse error: {error}"),
    };
    let mut services: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for job in &jobs {
        *services.entry(job.service.clone()).or_insert(0) += 1;
    }
    let sample = jobs
        .iter()
        .take(8)
        .enumerate()
        .map(|(i, j)| format!("{}. {}", i + 1, gdl_core::redact_sensitive_text(&j.raw)))
        .collect::<Vec<_>>()
        .join("\n");
    let service_lines = services
        .iter()
        .map(|(k, v)| format!("- {k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "File: {path}\nParsed jobs: {}\n\nServices:\n{}\n\nSample rows:\n{}\n\nThis preview does not import or change your current queue.",
        jobs.len(),
        if service_lines.is_empty() {
            "-".to_owned()
        } else {
            service_lines
        },
        if sample.is_empty() {
            "-".to_owned()
        } else {
            sample
        }
    )
}

/// JSON settings snapshot (session data) for export.
pub(crate) fn settings_snapshot_json(app: &App) -> String {
    let (commands, gdl_cmd) = crate::pages::run::persisted_session_secrets(
        &app.controller.editor_text,
        &app.controller.gdl_cmd,
    );
    let data = serde_json::json!({
        "commands": commands,
        "output_dir": app.controller.output_dir,
        "config_path": app.controller.config_path.as_deref().unwrap_or_default(),
        "gdl_cmd": gdl_cmd,
        "workers": app.controller.worker_count_setting,
        "retries": app.controller.retries_setting,
        "cookies": app.controller.cookies_browser,
        "delay_minutes": app.controller.delay_minutes,
        "archive": app.controller.archive_format,
        "compress": app.controller.compress_enabled,
        "webp": app.controller.convert_webp,
        "audit_mode": app.controller.audit_mode,
        "service_policy": app.controller.service_policy,
        "retry_strategy": app.controller.retry_strategy,
    });
    serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_owned())
}

/// Text shown when the queue finishes (notification / tray balloon equivalent).
pub(crate) fn finished_notification_text(indonesian: bool) -> &'static str {
    if indonesian {
        "Antrean download selesai."
    } else {
        "Download queue finished."
    }
}

/// Whether a window close should be blocked by a confirmation prompt.
pub(crate) fn should_confirm_close(active_workers: usize) -> bool {
    active_workers > 0
}

/// Close confirmation prompt (matches Python closeEvent intent).
pub(crate) fn close_confirm_prompt(indonesian: bool) -> (&'static str, &'static str) {
    if indonesian {
        (
            "Keluar",
            "Unduhan masih berjalan. Keluar sekarang akan menghentikan sesi GUI setelah konfirmasi. Lanjutkan?",
        )
    } else {
        (
            "Exit",
            "Downloads are still running. Exiting now will stop the GUI session after confirmation. Continue?",
        )
    }
}

/// Acceptable dropped file extensions for queue import.
pub(crate) fn is_supported_drop_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".txt")
        || lower.ends_with(".csv")
        || lower.ends_with(".xlsx")
        || lower.ends_with(".json")
}

/// Read a dropped/imported file into command text (best-effort; xlsx not parsed here).
pub(crate) fn read_import_path_as_text(path: &std::path::Path) -> Result<String, String> {
    let path_str = path.to_string_lossy();
    if !is_supported_drop_path(&path_str) {
        return Err(format!("Unsupported file type: {path_str}"));
    }
    let suffix = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if suffix == "xlsx" {
        return Err(
            "XLSX import preview is available from the Python workflow; use TXT/CSV in this port."
                .to_owned(),
        );
    }
    gdl_core::read_text_safely(path).map_err(|e| e.to_string())
}

pub(crate) fn handle_reports_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    snapshot: &ActionSnapshot,
    app_dir: PathBuf,
) -> bool {
    match action {
        "export-snapshot" => {
            let target = exports_dir(&app_dir).join(format!(
                "settings_snapshot_{}.json",
                format_utc_timestamp(gdl_queue::now_seconds()).replace(['-', ' ', ':'], "")
            ));
            let json = {
                let Ok(app) = app_arc.lock() else {
                    return true;
                };
                settings_snapshot_json(&app)
            };
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    gdl_core::atomic_write_text(&target, &json)
                        .map(|()| target.display().to_string())
                        .map_err(|e| e.to_string())
                },
                |window, app, result| match result {
                    Ok(path) => {
                        app.controller
                            .append_log(&format!("[snapshot] exported: {path}"));
                        window.set_message_title("Settings Snapshot".into());
                        window.set_message_text(format!("Settings exported:\n{path}").into());
                        window.set_show_message(true);
                        refresh(window, app, false);
                    }
                    Err(error) => {
                        app.controller
                            .append_log(&format!("[snapshot] failed: {error}"));
                        window.set_message_title("Settings Snapshot failed".into());
                        window.set_message_text(gdl_core::redact_sensitive_text(&error).into());
                        window.set_show_message(true);
                        refresh(window, app, false);
                    }
                },
            );
        }
        "import-preview" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .add_filter("Supported", &["txt", "csv", "xlsx"])
                        .pick_file()
                        .map(|path| {
                            let path_str = path.display().to_string();
                            read_import_path_as_text(&path)
                                .map(|text| (path_str, text))
                                .map_err(|error| error.to_string())
                        })
                },
                |window, app, picked| {
                    let Some(read) = picked else { return };
                    match read {
                        Ok((path_str, text)) => {
                            let msg = import_preview_text(&path_str, &text);
                            app.controller.append_log(&format!(
                                "[import-preview] {}",
                                gdl_core::redact_sensitive_text(&path_str)
                            ));
                            window.set_message_title("Import Preview".into());
                            window.set_message_text(msg.into());
                            window.set_show_message(true);
                        }
                        Err(error) => {
                            window.set_message_title("Import Preview Failed".into());
                            window.set_message_text(gdl_core::redact_sensitive_text(&error).into());
                            window.set_show_message(true);
                        }
                    }
                    refresh(window, app, false);
                },
            );
        }
        "notify-finished" => {
            let indonesian = snapshot.indonesian;
            if let Ok(mut app) = app_arc.lock() {
                let msg = finished_notification_text(indonesian);
                app.controller.append_log(&format!("[notify] {msg}"));
                window.set_message_title("Notification".into());
                window.set_message_text(msg.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "command-builder" => {
            let guide = gdl_tools::advanced_tools::gallery_dl_command_guide_text(Some(
                if snapshot.indonesian {
                    "Indonesia"
                } else {
                    "English"
                },
            ));
            if let Ok(mut app) = app_arc.lock() {
                app.controller
                    .append_log("[tools] command builder guide shown");
                window.set_message_title("Command Builder (Legacy)".into());
                window.set_message_text(gdl_core::redact_sensitive_text(guide).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "config-guide" => {
            let indonesian = snapshot.indonesian;
            let config_path = snapshot
                .config_path
                .clone()
                .unwrap_or_else(|| "(not detected)".to_owned());
            let guide =
                gdl_tools::system_tools::gallery_dl_config_guide_text(indonesian, &config_path);
            if let Ok(mut app) = app_arc.lock() {
                app.controller.append_log("[config] guide shown");
                window.set_message_title("Config Guide".into());
                window.set_message_text(gdl_core::redact_sensitive_text(&guide).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "service-policy-editor" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let mut lines = vec![
                "Service Rate Policy".to_owned(),
                "Format: service, worker limit, retry count, delay seconds.".to_owned(),
                "Current policies:".to_owned(),
            ];
            if app.controller.service_policy.is_empty() {
                lines.push("- (none)".to_owned());
            } else {
                for (service, policy) in &app.controller.service_policy {
                    lines.push(format!(
                        "- {service}: workers={}, retries={}, delay={}",
                        policy.get("workers").copied().unwrap_or(0),
                        policy.get("retries").copied().unwrap_or(0),
                        policy.get("delay").copied().unwrap_or(0),
                    ));
                }
            }
            lines.push(String::new());
            lines.push(
                "Edit via session/profile JSON in this port (dialog editor parity is limited)."
                    .to_owned(),
            );
            app.controller.append_log("[policy] service policy shown");
            window.set_message_title("Service Policy Editor".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
            refresh(window, &mut app, false);
        }
        "retry-strategy-editor" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let mut lines = vec![
                "Retry Strategy".to_owned(),
                "Choose which error types Retry Failed may retry. Auth, config, path, and not-found errors are usually unsafe to retry blindly.".to_owned(),
                String::new(),
            ];
            for (name, enabled) in &app.controller.retry_strategy {
                lines.push(format!("[{}] {name}", if *enabled { 'x' } else { ' ' }));
            }
            lines.push(String::new());
            lines.push(
                "Toggle via session/profile JSON in this port (checkbox dialog parity is limited)."
                    .to_owned(),
            );
            app.controller.append_log("[policy] retry strategy shown");
            window.set_message_title("Retry Strategy Editor".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
            refresh(window, &mut app, false);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_preview_reports_counts_and_sample() {
        let text =
            "https://kemono.cr/api/v1/discord/channel/1\n#tag\nhttps://coomer.st/onlyfans/user/a\n";
        let msg = import_preview_text("links.txt", text);
        assert!(msg.contains("Parsed jobs:"));
        assert!(msg.contains("Services:"));
        assert!(msg.contains("This preview does not import or change your current queue."));
    }

    #[test]
    fn finished_notification_text_matches_language() {
        assert_eq!(
            finished_notification_text(false),
            "Download queue finished."
        );
        assert_eq!(
            finished_notification_text(true),
            "Antrean download selesai."
        );
    }

    #[test]
    fn close_confirm_only_when_running() {
        assert!(!should_confirm_close(0));
        assert!(should_confirm_close(2));
        let (title, prompt) = close_confirm_prompt(false);
        assert_eq!(title, "Exit");
        assert!(prompt.contains("Downloads are still running"));
    }

    #[test]
    fn supported_drop_path_filters_extensions() {
        assert!(is_supported_drop_path("C:/a/b/links.TXT"));
        assert!(is_supported_drop_path("queue.csv"));
        assert!(is_supported_drop_path("db.xlsx"));
        assert!(!is_supported_drop_path("image.png"));
    }
}
