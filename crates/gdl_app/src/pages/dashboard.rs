//! Dashboard page: activity/ETA display formulas, toggle-audit and
//! clear-input controller arms, and the dashboard action-bar / rail /
//! help-center actions (`import`, `paste`, `composer`, `manage`, help
//! exports) from `handle_action`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::app::AppWindow;
use crate::app::{
    ActionSnapshot, App, refresh, shortcut_bindings_text, show_report_messages, spawn_and_post,
    sync_settings_from_window, write_text_and_report,
};

/// Dashboard activity-trace level (`dashboard_ui._update_counts`):
/// processed fraction, raised to `active/capacity * 0.65` while workers run.
///
/// With no data at all (nothing loaded, nothing running) this returns
/// `0.0` so the graph renders empty — the Python widget's initial fake
/// samples are not reproduced.
pub(crate) fn activity_level(
    processed: usize,
    total: usize,
    active: usize,
    capacity: usize,
) -> f32 {
    if total == 0 && active == 0 {
        return 0.0;
    }
    let mut level = if total > 0 {
        processed as f32 / total as f32
    } else {
        0.0
    };
    if active > 0 {
        let capacity = capacity.max(1) as f32;
        level = level.max(active as f32 / capacity * 0.65);
    }
    level.clamp(0.04, 1.0)
}

/// Display form of the controller ETA text: the dashboard shows an em dash
/// while idle (`ETA: —`), the queue port keeps the Python `ETA: -`.
pub(crate) fn eta_display(raw: &str, indonesian: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.ends_with('-') {
        if indonesian {
            "Sisa waktu: —".to_owned()
        } else {
            "ETA: —".to_owned()
        }
    } else {
        trimmed.to_owned()
    }
}

/// Metric ETA value: the part after `ETA:`/`Sisa waktu:` (dashboard mirror).
pub(crate) fn eta_metric(raw: &str, indonesian: bool) -> String {
    let display = eta_display(raw, indonesian);
    display
        .strip_prefix("ETA:")
        .or_else(|| display.strip_prefix("Sisa waktu:"))
        .map_or(display.clone(), |rest| rest.trim().to_owned())
}

/// `toggle-audit` controller arm (Feature Hub > Interface Helpers).
pub(crate) fn toggle_audit_controller_action(
    window: &AppWindow,
    app: &mut App,
    snapshot: &ActionSnapshot,
) {
    let (enabled, message, log_line) =
        gdl_reports::toggle_audit_mode(snapshot.audit_mode, snapshot.indonesian);
    app.controller.audit_mode = enabled;
    window.set_audit_on(enabled);
    app.controller.append_log(&log_line);
    window.set_message_title(message.title.into());
    window.set_message_text(message.message.into());
    window.set_show_message(true);
}

/// `clear-input` controller arm (left rail Clear button).
pub(crate) fn clear_input_controller_action(window: &AppWindow, app: &mut App) {
    if app.controller.clear_input() {
        window.set_commands_text(String::new().into());
        app.models_dirty = true;
    }
}

pub(crate) fn handle_dashboard_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    app_dir: PathBuf,
) -> bool {
    match action {
        "import" => {
            let original = window.get_commands_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .add_filter(
                            "Gallery-dl databases",
                            &["txt", "csv", "xlsx", "tsv", "conf", "json"],
                        )
                        .set_directory(&app_dir)
                        .pick_file();
                    picked
                        .map(|path| {
                            gdl_queue::read_import_as_commands(&path).map(|text| (path, text))
                        })
                        .transpose()
                },
                move |window, app, result| {
                    let (path, text) = match result {
                        Ok(Some(imported)) => imported,
                        Ok(None) => return,
                        Err(error) => {
                            show_report_messages(
                                window,
                                app,
                                &[gdl_reports::ReportMessage::error("Import failed", error)],
                            );
                            return;
                        }
                    };
                    // The Import button is disabled while running, but the
                    // Ctrl+O shortcut is not: refuse like Python instead of
                    // overwriting the editor under a live run.
                    if app.controller.is_busy() {
                        let message = if app.controller.ui_is_indonesian() {
                            "Hentikan unduhan saat ini sebelum mengimpor daftar baru."
                        } else {
                            "Stop the current download before importing a new list."
                        };
                        app.controller
                            .append_log("[import] ignored: a download is running.");
                        window.set_message_title("Import".into());
                        window.set_message_text(message.into());
                        window.set_show_message(true);
                        return;
                    }
                    if window.get_commands_text().as_str() != original {
                        show_report_messages(
                            window,
                            app,
                            &[gdl_reports::ReportMessage::info(
                                "Import",
                                "The queue changed while the import was open. Open the file again to replace the current queue.",
                            )],
                        );
                        return;
                    }
                    if !app.controller.replace_editor_text(text.clone()) {
                        crate::app::show_first_message(window, app);
                        return;
                    }
                    app.controller.current_file = Some(path.display().to_string());
                    app.controller
                        .append_log(&format!("[input] imported: {}", path.display()));
                    window.set_commands_text(text.into());
                    app.models_dirty = true;
                },
            );
        }
        "paste" => {
            if let Ok(mut app) = app_arc.lock() {
                match crate::pages::composer::read_clipboard_text() {
                    Ok(text) if app.controller.paste_clipboard_text(&text) => {
                        window.set_commands_text(app.controller.editor_text.clone().into());
                        app.models_dirty = true;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        window.set_message_title("Paste".into());
                        window.set_message_text(error.into());
                        window.set_show_message(true);
                    }
                }
                refresh(window, &mut app, false);
            }
        }
        "composer" => {
            if let Ok(mut app) = app_arc.lock() {
                sync_settings_from_window(window, &mut app);
                let count = app.controller.jobs.len();
                let indonesian = app.controller.ui_is_indonesian();
                let text = if indonesian {
                    format!(
                        "Download Composer\n\nSusun tautan dan opsi untuk job ini, lalu tambahkan ke antrean.\n\n\
                         Editor saat ini berisi {count} job. Tempel satu URL atau satu command gallery-dl lengkap per baris di editor Links / Commands, \
                         lalu tekan UNDUH. Preset situs & URL builder tersedia lewat crate gdl_links (url_builder) untuk build lanjutan.\n\n{}",
                        shortcut_bindings_text()
                    )
                } else {
                    format!(
                        "Download Composer\n\nBuild links and options for these jobs, then add them to the queue.\n\n\
                         The editor currently holds {count} job(s). Paste one URL or one full gallery-dl command per line in the Links / Commands \
                         editor, then press DOWNLOAD. Site presets & the URL builder live in the gdl_links crate (url_builder) for advanced builds.\n\n{}",
                        shortcut_bindings_text()
                    )
                };
                app.controller.append_log("[composer] opened");
                window.set_message_title("Download Composer".into());
                window.set_message_text(text.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "manage" => {
            if let Ok(mut app) = app_arc.lock() {
                sync_settings_from_window(window, &mut app);
                let controller = &app.controller;
                let text = format!(
                    "Management Center\n\nApplication status, folders, backups, library, schedules and accounts.\n\n\
                     App data: {}\nGallery-dl: {}\nConfig: {}\nOutput: {}\nJobs: {}  Done: {}  Failed: {}\nFeature store: {}\n\n\
                     Backups, archive and compression live in the Feature Hub; schedules/accounts are stored in the feature-store SQLite database.",
                    app.app_dir.display(),
                    if controller.gdl_cmd.is_empty() {
                        "(not detected)"
                    } else {
                        &controller.gdl_cmd
                    },
                    controller
                        .config_path
                        .as_deref()
                        .unwrap_or("(not detected)"),
                    controller.output_dir,
                    controller.jobs.len(),
                    controller.done_indices.len(),
                    controller.failed_indices.len(),
                    app.store
                        .as_ref()
                        .map_or("(unavailable)".to_owned(), |store| store
                            .path()
                            .display()
                            .to_string()),
                );
                app.controller.append_log("[manage] opened");
                window.set_message_title("Manage".into());
                window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "help-copy" => {
            if let Ok(mut app) = app_arc.lock() {
                match crate::pages::composer::copy_to_clipboard(&gdl_reports::sample_txt_database())
                {
                    Ok(()) => app
                        .controller
                        .append_log("[help] guide copied to clipboard"),
                    Err(error) => {
                        window.set_message_title("Copy Guide".into());
                        window.set_message_text(error.into());
                        window.set_show_message(true);
                    }
                }
                refresh(window, &mut app, false);
            }
        }
        "help-export-txt" => {
            let target = app_dir.join("gallery_dl_database_example.txt");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let text = gdl_reports::sample_txt_database();
                    write_text_and_report(&target, &text, "TXT Example")
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "help-export-csv" => {
            let target = app_dir.join("gallery_dl_database_template.csv");
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::write_csv_template(&target),
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "help-export-xlsx" => {
            let target = app_dir.join("gallery_dl_database_template.xlsx");
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::write_xlsx_template(&target),
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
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
    fn activity_level_matches_dashboard_formula() {
        // No data (nothing loaded, nothing running): the graph is empty.
        assert_eq!(activity_level(0, 0, 0, 3), 0.0);
        assert!((activity_level(1, 4, 0, 3) - 0.25).abs() < f32::EPSILON);
        // With data the Python floor applies: running workers raise the
        // trace to active/capacity * 0.65.
        assert!((activity_level(0, 10, 3, 3) - 0.65).abs() < 1e-6);
        assert_eq!(activity_level(99, 10, 0, 3), 1.0);
        assert_eq!(activity_level(0, 10, 0, 3), 0.04);
    }

    #[test]
    fn eta_display_uses_dashboard_dash_when_idle() {
        assert_eq!(eta_display("ETA: -", false), "ETA: —");
        assert_eq!(eta_display("Sisa waktu: -", true), "Sisa waktu: —");
        assert_eq!(eta_display("ETA: 2m 5s", false), "ETA: 2m 5s");
        assert_eq!(eta_metric("ETA: —", false), "—");
    }
}
