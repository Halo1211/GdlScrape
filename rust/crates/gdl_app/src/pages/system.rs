//! System page: gallery-dl/config system actions, health/version/config
//! probes and the starter config template.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::app::AppWindow;
use crate::app::{
    ActionSnapshot, App, app_dir_path, refresh, show_report_messages, spawn_and_post,
    write_text_and_report,
};

/// Starter gallery-dl config (window.py `_patched_gallery_dl_config_template_text`,
/// "Safe default" preset, JSON only — no comments/placeholders).
pub(crate) fn build_config_template_text(output_dir: &str, retries: i64, browser: &str) -> String {
    let archive = app_dir_path()
        .join("gallery-dl-archive.sqlite3")
        .display()
        .to_string()
        .replace('\\', "/");
    let out_dir = gdl_core::safe_expand_path(output_dir)
        .display()
        .to_string()
        .replace('\\', "/");
    let retries = retries.max(4);
    let mut extractor = serde_json::json!({
        "base-directory": out_dir,
        "directory": ["{category}", "{subcategory}", "{user[id]|user[name]|username|author|id}"],
        "filename": "{id}_{num}_{filename}.{extension}",
        "archive": archive,
        "archive-pragma": ["journal_mode=WAL", "synchronous=NORMAL"],
        "archive-event": ["file"],
        "archive-mode": "file",
        "skip": true,
        "retries": retries,
        "timeout": 30.0,
        "sleep-request": "1.0-2.0",
        "sleep-429": "60-180",
        "path-restrict": if cfg!(windows) { "windows" } else { "auto" },
        "path-replace": "_",
        "path-strip": "auto",
        "keywords-default": "unknown",
    });
    if browser != "none"
        && !browser.is_empty()
        && let Some(map) = extractor.as_object_mut()
    {
        map.insert("cookies".to_owned(), serde_json::json!([browser]));
        map.insert("cookies-update".to_owned(), serde_json::json!(true));
    }
    let data = serde_json::json!({
        "extractor": extractor,
        "downloader": {"part": true, "mtime": true, "retries": retries, "timeout": 30.0},
        "output": {
            "progress": true,
            "log": "[{name}][{levelname}] {message}",
            "errorfile": format!("{}/gallery-dl-errors.txt", app_dir_path().display().to_string().replace('\\', "/")),
            "unsupportedfile": format!("{}/gallery-dl-unsupported.txt", app_dir_path().display().to_string().replace('\\', "/")),
        },
    });
    serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_owned())
}

pub(crate) fn health_report_text(
    gdl_cmd: &str,
    config_path: Option<&str>,
    output_dir: &str,
) -> String {
    let deps = gdl_core::dependency_status();
    let mut lines = vec![
        "Health Check".to_owned(),
        "=================".to_owned(),
        format!(
            "gallery-dl: {}",
            if gdl_cmd.is_empty() {
                "(not detected)".to_owned()
            } else {
                gdl_cmd.to_owned()
            }
        ),
        format!("config: {}", config_path.unwrap_or("(not detected)")),
        format!("output dir: {output_dir}"),
        format!(
            "output exists: {}",
            gdl_core::safe_expand_path(output_dir).exists()
        ),
        String::new(),
        "Dependencies:".to_owned(),
    ];
    for (name, ok) in &deps {
        lines.push(format!("- {name}: {}", if *ok { "OK" } else { "MISSING" }));
    }
    gdl_core::redact_sensitive_text(&lines.join("\n"))
}

pub(crate) fn gallery_dl_version_text(gdl_cmd: &str) -> String {
    let command = if gdl_cmd.is_empty() {
        "gallery-dl"
    } else {
        gdl_cmd
    };
    // Argument list only — never a shell.
    match std::process::Command::new(command)
        .arg("--version")
        .output()
    {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            if !stderr.trim().is_empty() {
                text.push_str(&stderr);
            }
            if text.trim().is_empty() {
                format!(
                    "gallery-dl --version exited with code {:?}",
                    output.status.code()
                )
            } else {
                text.trim().to_owned()
            }
        }
        Err(error) => format!("Could not run {command} --version: {error}"),
    }
}

pub(crate) fn validate_config_text(config_path: Option<&str>) -> String {
    let Some(path) = config_path.filter(|value| !value.is_empty()) else {
        return "No config path is selected/detected.".to_owned();
    };
    let expanded = gdl_core::safe_expand_path(path);
    let text = match gdl_core::read_text_safely(&expanded) {
        Ok(text) => text,
        Err(error) => return format!("Could not read config:\n{error}"),
    };
    match gdl_config::parse_config_json(&text) {
        Ok(data) => {
            let advice = gdl_config::inspect_config(&data, None);
            let mut lines = vec![
                format!("Config OK (JSON): {}", expanded.display()),
                format!("Top-level sections: {}", data.len()),
            ];
            for item in &advice {
                lines.push(format!("- {}: {}", item.path, item.message.0));
            }
            if advice.is_empty() {
                lines.push("No config issues found.".to_owned());
            }
            gdl_core::redact_sensitive_text(&lines.join("\n"))
        }
        Err(error) => format!("Config is not valid JSON:\n{error}"),
    }
}

pub(crate) fn open_or_create_config(config_path: Option<&str>) -> String {
    let Some(path) = config_path.filter(|value| !value.is_empty()) else {
        return "No config path is selected/detected.".to_owned();
    };
    let expanded = gdl_core::safe_expand_path(path);
    if !expanded.exists() {
        if let Some(parent) = expanded.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = gdl_core::atomic_write_text(&expanded, "{}\n") {
            return format!("Could not create config:\n{error}");
        }
    }
    if gdl_core::open_path(&expanded) {
        format!("Opened config:\n{}", expanded.display())
    } else {
        format!("Could not open config:\n{}", expanded.display())
    }
}

pub(crate) fn handle_system_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    snapshot: &ActionSnapshot,
    app_dir: PathBuf,
) -> bool {
    match action {
        "open-output" => {
            let output = snapshot.output_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gdl_core::open_path(Path::new(&output)),
                |_window, app, opened| {
                    app.controller.append_log(&format!(
                        "[destination] open output folder: {}",
                        if opened { "ok" } else { "failed" }
                    ));
                },
            );
        }
        "config" => {
            window.set_active_page(6);
            if let Ok(mut app) = app_arc.lock() {
                let config_text = app
                    .controller
                    .config_path
                    .clone()
                    .unwrap_or_else(|| "no config selected".to_owned());
                app.controller
                    .append_log(&format!("[config] {config_text}"));
                refresh(window, &mut app, false);
            }
        }
        "health" => {
            let gdl_cmd = snapshot.gdl_cmd.clone();
            let config_path = snapshot.config_path.clone();
            let output_dir = snapshot.output_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || health_report_text(&gdl_cmd, config_path.as_deref(), &output_dir),
                |window, app, text| {
                    app.controller.append_log("[health] check finished");
                    window.set_message_title("Health Check".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "version" => {
            let gdl_cmd = snapshot.gdl_cmd.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gallery_dl_version_text(&gdl_cmd),
                |window, app, text| {
                    app.controller
                        .append_log("[version] gallery-dl --version checked");
                    window.set_message_title("Check gallery-dl version".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "validate-config" => {
            let config_path = snapshot.config_path.clone();
            spawn_and_post(
                window,
                app_arc,
                move || validate_config_text(config_path.as_deref()),
                |window, app, text| {
                    app.controller.append_log("[config] validation finished");
                    window.set_message_title("Validate Config".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "open-config" => {
            let config_path = snapshot.config_path.clone();
            spawn_and_post(
                window,
                app_arc,
                move || open_or_create_config(config_path.as_deref()),
                |window, app, text| {
                    app.controller.append_log(&format!("[config] {text}"));
                    window.set_message_title("Open/Create Config".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "set-gdl" => {
            spawn_and_post(
                window,
                app_arc,
                move || rfd::FileDialog::new().pick_file(),
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.display().to_string();
                        app.controller.gdl_cmd = text.clone();
                        window.set_gdl_cmd_text(text.into());
                        let _ = app.controller.refresh_env();
                        app.controller
                            .append_log("[system] gallery-dl path updated.");
                    }
                },
            );
        }
        "choose-config" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .add_filter("gallery-dl config", &["json", "conf"])
                        .pick_file()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.display().to_string();
                        app.controller.config_path = Some(text.clone());
                        window.set_config_path_text(text.into());
                        let _ = app.controller.refresh_env();
                        app.controller.append_log("[system] config path updated.");
                    }
                },
            );
        }
        "open-app-data" => {
            let dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gdl_core::open_path(&dir),
                |_window, app, opened| {
                    app.controller.append_log(&format!(
                        "[system] open app data folder: {}",
                        if opened { "ok" } else { "failed" }
                    ));
                },
            );
        }
        "config-template" => {
            let text = build_config_template_text(
                &snapshot.output_dir,
                snapshot.retries,
                &snapshot.cookies,
            );
            let target = app_dir.join("gallery-dl-config-template.json");
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Config Template"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "dependency-helper" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let deps = gdl_core::dependency_status();
                    gdl_reports::dependency_helper_text(&deps)
                },
                |window, app, text| {
                    app.controller
                        .append_log("[system] dependency helper shown");
                    window.set_message_title("Dependency Helper".into());
                    window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                    window.set_show_message(true);
                },
            );
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_template_has_base_directory_and_browser_cookies() {
        let text = build_config_template_text("./downloads", 2, "firefox");
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON template");
        assert_eq!(value["extractor"]["archive-mode"], "file");
        assert_eq!(value["extractor"]["retries"], 4);
        assert_eq!(value["extractor"]["cookies"][0], "firefox");
        assert_eq!(value["downloader"]["part"], true);
        let plain = build_config_template_text("./downloads", 9, "none");
        let plain_value: serde_json::Value =
            serde_json::from_str(&plain).expect("valid JSON template");
        assert!(plain_value["extractor"].get("cookies").is_none());
        assert_eq!(plain_value["extractor"]["retries"], 9);
    }
}
