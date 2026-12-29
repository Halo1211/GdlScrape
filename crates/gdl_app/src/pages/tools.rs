//! Tools page: queue/report tool actions (exports, log analysis, archive
//! and backup helpers) plus the Tools controller arms.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gdl_core::DownloadJob;

use crate::app::AppWindow;
use crate::app::{
    ActionSnapshot, App, app_dir_path, collect_messages, exports_dir, format_utc_timestamp, lock,
    refresh, show_report_messages, spawn_and_post,
};

/// Sort jobs by (service, tag, url) for Group/Sort Queue.
pub(crate) fn sort_jobs_by_service(jobs: &mut [DownloadJob]) {
    jobs.sort_by(|a, b| {
        (a.service.as_str(), a.tag.as_str(), a.url.as_str()).cmp(&(
            b.service.as_str(),
            b.tag.as_str(),
            b.url.as_str(),
        ))
    });
}

/// Sort jobs by (tag, service, url) for Group/Sort Queue.
pub(crate) fn sort_jobs_by_tag(jobs: &mut [DownloadJob]) {
    jobs.sort_by(|a, b| {
        (a.tag.as_str(), a.service.as_str(), a.url.as_str()).cmp(&(
            b.tag.as_str(),
            b.service.as_str(),
            b.url.as_str(),
        ))
    });
}

/// Rewrite plain-URL tagged rows into `gallery-dl -d "<out>/<tag>" <url>`
/// commands (Tools -> Output by Tag).
pub(crate) fn output_by_tag_text(jobs: &[DownloadJob], output_dir: &str) -> String {
    let base = output_dir.trim_end_matches(['/', '\\']);
    let mut job_index = 0usize;
    let lines = gdl_core::jobs_to_database_text(jobs)
        .lines()
        .map(|line| {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                return line.to_owned();
            }
            let Some(job) = jobs.get(job_index) else {
                return line.to_owned();
            };
            job_index += 1;
            if can_set_output_by_tag(job) {
                let tag = gdl_core::safe_filename(job.tag.trim());
                let folder = if output_dir.is_empty() {
                    tag
                } else {
                    format!("{base}/{tag}")
                }
                .replace('\\', "/");
                format!(
                    "gallery-dl -d \"{}\" {}",
                    folder.replace('"', "\\\""),
                    job.url
                )
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>();
    lines.join("\n")
}

fn can_set_output_by_tag(job: &DownloadJob) -> bool {
    !job.is_command
        && !job.tag.trim().is_empty()
        && job.raw == job.url
        && (job.dest.is_empty() || job.dest == "-")
}

pub(crate) fn output_by_tag_queue_is_current(
    window: &AppWindow,
    app: &App,
    original: &str,
) -> bool {
    !app.controller.is_busy()
        && app.controller.editor_text == original
        && window.get_commands_text().as_str() == original
}

pub(crate) fn show_output_by_tag_conflict(window: &AppWindow) {
    window.set_message_title("Output by Tag".into());
    window.set_message_text(if window.get_indonesian() {
        "Antrean berubah atau aplikasi sedang sibuk. Jalankan Output by Tag lagi saat antrean siap."
            .into()
    } else {
        "The queue changed or the app is busy. Run Output by Tag again when the queue is ready."
            .into()
    });
    window.set_show_message(true);
}

pub(crate) fn validate_dry_run_job(
    job: &DownloadJob,
    command: &str,
    config: Option<&str>,
    output: &str,
    cookies: &str,
    retries: i64,
    policy: &BTreeMap<String, gdl_core::ServicePolicy>,
) -> Result<(), String> {
    if !job.is_command && job.url.trim().is_empty() {
        return Err("URL is empty".to_owned());
    }
    gdl_worker::build_command(command, config, output, cookies, retries, "", job, policy)
        .map(|_| ())
}

/// Archive path snippet shown by the Archive Path Assistant.
pub(crate) fn archive_path_snippet() -> String {
    let archive = app_dir_path()
        .join("gallery-dl-archive.sqlite3")
        .display()
        .to_string()
        .replace('\\', "/");
    format!(
        "\"extractor\": {{\n    \"archive\": \"{archive}\",\n    \"archive-pragma\": [\"journal_mode=WAL\", \"synchronous=NORMAL\"],\n    \"archive-event\": [\"file\"],\n    \"archive-mode\": \"file\"\n}}"
    )
}

pub(crate) fn timestamp_slug_now() -> String {
    format_utc_timestamp(gdl_queue::now_seconds()).replace(['-', ' ', ':'], "")
}

pub(crate) fn tools_controller_action(window: &AppWindow, app: &mut App, action: &str) {
    match action {
        "resume-unfinished" => {
            if !app.controller.is_busy() && app.controller.flush_pending_text_edits() {
                let indices: Vec<usize> = app
                    .controller
                    .current_run_indices()
                    .into_iter()
                    .filter(|index| !app.controller.done_indices.contains(index))
                    .collect();
                if indices.is_empty() {
                    app.controller
                        .append_log("[queue] no unfinished rows to resume.");
                } else {
                    let _ =
                        app.controller
                            .start_indices(&indices, false, "manual-resume", None, false);
                }
            }
        }
        "dry-run" => {
            if !app.controller.is_busy() && !app.controller.flush_pending_text_edits() {
                return;
            }
            let mut lines = Vec::new();
            for (index, job) in app.controller.jobs.iter().enumerate() {
                let validation = validate_dry_run_job(
                    job,
                    &app.controller.gdl_cmd,
                    app.controller.config_path.as_deref(),
                    &app.controller.output_dir,
                    &app.controller.cookies_browser,
                    app.controller.retries_setting,
                    &app.controller.service_policy,
                );
                let ok = validation.is_ok();
                lines.push(format!(
                    "{} #{}. {}{}",
                    if ok { "OK" } else { "FAIL" },
                    index + 1,
                    gdl_core::redact_sensitive_text(&job.raw),
                    validation
                        .err()
                        .map(|error| format!(" — {error}"))
                        .unwrap_or_default()
                ));
            }
            if lines.is_empty() {
                lines.push("No jobs to validate.".to_owned());
            }
            app.controller.append_log("[dry-run] validation finished");
            window.set_message_title("Dry-run".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
            app.models_dirty = true;
        }
        "group-sort" => {
            if !app.controller.is_busy() && !app.controller.flush_pending_text_edits() {
                return;
            }
            let mut by_service: BTreeMap<String, usize> = BTreeMap::new();
            let mut by_tag: BTreeMap<String, usize> = BTreeMap::new();
            for job in &app.controller.jobs {
                *by_service.entry(job.service.clone()).or_insert(0) += 1;
                let tag = if job.tag.is_empty() {
                    "(untagged)"
                } else {
                    &job.tag
                };
                *by_tag.entry(tag.to_owned()).or_insert(0) += 1;
            }
            let format_map = |title: &str, map: &BTreeMap<String, usize>| -> String {
                let mut text = format!("{title}:\n");
                for (key, count) in map {
                    text.push_str(&format!("- {key}: {count}\n"));
                }
                text
            };
            let text = format!(
                "{}\n{}",
                format_map("By service", &by_service),
                format_map("By tag", &by_tag)
            );
            app.controller.append_log("[queue] group counts shown");
            window.set_message_title("Group/Sort".into());
            window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
            window.set_show_message(true);
        }
        "sort-service" | "sort-tag" => {
            if app.controller.is_busy() {
                app.controller
                    .append_log("[queue] stop current download before sorting the queue.");
                window.set_message_title("Sort Queue".into());
                window.set_message_text("Stop current download before sorting the queue.".into());
                window.set_show_message(true);
                return;
            }
            if !app.controller.flush_pending_text_edits() {
                return;
            }
            let mut sorted = app.controller.jobs.clone();
            let field = if action == "sort-service" {
                sort_jobs_by_service(&mut sorted);
                "service"
            } else {
                sort_jobs_by_tag(&mut sorted);
                "tag"
            };
            let text = gdl_core::jobs_to_database_text(&sorted);
            if !app.controller.replace_editor_text(text.clone()) {
                return;
            }
            for (job, sorted_job) in app.controller.jobs.iter_mut().zip(sorted) {
                job.enabled = sorted_job.enabled;
            }
            window.set_commands_text(text.into());
            app.controller
                .append_log(&format!("[queue] sorted by {field}"));
            app.models_dirty = true;
        }
        "retry-strategy" => {
            let mut lines = vec!["Retry Strategy:".to_owned()];
            for (name, enabled) in &app.controller.retry_strategy {
                lines.push(format!("- {name}: {}", if *enabled { "on" } else { "off" }));
            }
            app.controller.append_log("[queue] retry strategy shown");
            window.set_message_title("Retry Strategy".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
        }
        "rate-policy" => {
            let limits = app.controller.service_worker_limits();
            let text = if limits.is_empty() {
                "Rate Policy\n\nNo per-service worker limits configured. \
                 Policies are stored per service (workers / retries / delay seconds) \
                 in the GUI session; an empty policy means gallery-dl defaults apply."
                    .to_owned()
            } else {
                let mut lines = vec!["Rate Policy:".to_owned()];
                for (service, limit) in &limits {
                    lines.push(format!("- {service}: max {limit} worker(s)"));
                }
                lines.join("\n")
            };
            app.controller.append_log("[queue] rate policy shown");
            window.set_message_title("Rate Policy".into());
            window.set_message_text(text.into());
            window.set_show_message(true);
        }
        _ => {}
    }
}

pub(crate) fn handle_tools_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    snapshot: &ActionSnapshot,
    app_dir: PathBuf,
) -> bool {
    match action {
        "export-failed" => {
            let target = exports_dir(&app_dir).join("failed-commands.txt");
            let jobs = snapshot.jobs.clone();
            let (failed, stopped, cancelled) = (
                snapshot.failed.clone(),
                snapshot.stopped.clone(),
                snapshot.cancelled.clone(),
            );
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_failed_export(
                        &target,
                        &jobs,
                        &failed,
                        &stopped,
                        &cancelled,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "export-logs" => {
            let target = exports_dir(&app_dir).join("combined-logs.txt");
            let lines = snapshot.log_lines.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_logs_export(
                        &target,
                        &lines,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "analyze-logs" => {
            if let Ok(mut app) = app_arc.lock() {
                let counts = gdl_reports::analyze_log_lines(&snapshot.log_lines);
                let text = gdl_reports::log_analyzer_text(&counts);
                app.controller.append_log("[report] log analysis finished");
                window.set_message_title("Analyze Logs".into());
                window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "output-by-tag" => {
            let jobs = {
                let Ok(mut app) = app_arc.lock() else {
                    return true;
                };
                if app.controller.is_busy() {
                    drop(app);
                    window.set_message_title("Output by Tag".into());
                    window.set_message_text(
                        "Stop the current download before changing the queue.".into(),
                    );
                    window.set_show_message(true);
                    return true;
                }
                app.controller.editor_text = snapshot.editor_text.clone();
                if !app.controller.rebuild_from_text() {
                    crate::app::show_first_message(window, &mut app);
                    return true;
                }
                app.controller.jobs.clone()
            };
            let original = snapshot.editor_text.clone();
            let start_dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .set_directory(&start_dir)
                        .pick_folder()
                        .map(|folder| {
                            let text = output_by_tag_text(&jobs, &folder.display().to_string());
                            let count =
                                jobs.iter().filter(|job| can_set_output_by_tag(job)).count();
                            (original, text, count)
                        })
                },
                |window, app, candidate| {
                    let Some((original, text, count)) = candidate else {
                        return;
                    };
                    if window.get_show_confirm()
                        || !output_by_tag_queue_is_current(window, app, &original)
                    {
                        show_output_by_tag_conflict(window);
                        return;
                    }
                    if count == 0 {
                        window.set_message_title("Output by Tag".into());
                        window.set_message_text(
                            "No tagged URL rows without an explicit destination were found.".into(),
                        );
                        window.set_show_message(true);
                        return;
                    }
                    app.pending_output_by_tag = Some((original, text));
                    app.pending_resume = Some("apply-output-by-tag".to_owned());
                    window.set_confirm_title("Output by Tag".into());
                    window.set_confirm_prompt(
                        format!("Apply tag-based destination to {count} row(s)?").into(),
                    );
                    window.set_show_confirm(true);
                },
            );
        }
        "export-error-csv" => {
            let target = exports_dir(&app_dir).join("error-summary.csv");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_error_summary_csv(
                        &target,
                        &jobs,
                        &results,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "error-html" => {
            let target = exports_dir(&app_dir).join("error-report.html");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    match gdl_reports::error_report_html(&jobs, &results) {
                        gdl_reports::ErrorReportOutcome::Html(_html) => {
                            let _ = gdl_reports::write_error_report(
                                &target,
                                &jobs,
                                &results,
                                &mut on_log,
                                &mut on_message,
                            );
                        }
                        gdl_reports::ErrorReportOutcome::NoResults => {
                            lock(&messages).push(gdl_reports::ReportMessage::info(
                                "Error HTML",
                                "No results yet.",
                            ));
                        }
                        gdl_reports::ErrorReportOutcome::NoErrors => {
                            lock(&messages).push(gdl_reports::ReportMessage::info(
                                "Error HTML",
                                "No errors to report.",
                            ));
                        }
                    }
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "audit-html" => {
            let target = exports_dir(&app_dir).join("audit-report.html");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            let log_lines = snapshot.log_lines.clone();
            let gdl_cmd = snapshot.gdl_cmd.clone();
            let config_path = snapshot.config_path.clone();
            let cookies = snapshot.cookies.clone();
            let retries = snapshot.retries;
            let workers = snapshot.workers;
            let audit_mode = snapshot.audit_mode;
            let compact_mode = snapshot.compact_mode;
            let output_dir = snapshot.output_dir.clone();
            let indonesian = snapshot.indonesian;
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let input = gdl_reports::DiagnosticInput {
                        output_text: &output_dir,
                        config_path: config_path.as_deref(),
                        gallery_dl_command: Some(&gdl_cmd),
                        jobs: jobs.len(),
                        done: results.values().filter(|r| r.status == "done").count(),
                        failed: results.values().filter(|r| r.status == "failed").count(),
                        stopped: results.values().filter(|r| r.status == "stopped").count(),
                        cancelled: results.values().filter(|r| r.status == "cancelled").count(),
                        workers: workers.min(32) as i64,
                        cookies_browser: &cookies,
                        retries,
                        audit_mode,
                        compact_mode,
                        log_lines: &log_lines,
                    };
                    let data = gdl_reports::diagnostic_data(&input);
                    let html = gdl_reports::diagnostic_html(&data, &jobs, &results);
                    let _ = indonesian;
                    let _ = gdl_reports::write_audit_report(
                        &target,
                        &html,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "export-txt" => {
            let target = exports_dir(&app_dir).join("current-commands.txt");
            let text = snapshot.editor_text.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ =
                        gdl_reports::write_txt_export(&target, &text, &mut on_log, &mut on_message);
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "archive-help" => {
            if let Ok(mut app) = app_arc.lock() {
                let text = gdl_reports::gallery_dl_archive_help_text();
                window.set_message_title("Archive Help".into());
                window.set_message_text(text.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "archive-path" => {
            if let Ok(mut app) = app_arc.lock() {
                app.controller.append_log("[archive] path assistant shown");
                window.set_message_title("Archive Path Assistant".into());
                window.set_message_text(archive_path_snippet().into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "archive-config" => {
            let target = exports_dir(&app_dir).join("archive-config-example.json");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::export_archive_config_example(&target, &|| {
                        gdl_core::app_data_dir()
                    })
                },
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "backup-config" => {
            let config_path = snapshot.config_path.clone();
            let backup_dir = app_dir.join("backups");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::backup_config_file(config_path.as_deref(), &backup_dir, &|| {
                        gdl_core::app_data_dir()
                    })
                },
                |window, app, result| match result {
                    Ok(path) => {
                        show_report_messages(
                            window,
                            app,
                            &[gdl_reports::backup_completed_message(&path)],
                        );
                    }
                    Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "backup-app-data" => {
            let source = app_dir.clone();
            let backup_dir = app_dir.join("backups");
            let target = gdl_reports::app_data_backup_target(&backup_dir);
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::write_app_data_backup(&source, &backup_dir, &target, None)
                        .map(|()| target)
                        .map_err(|error| error.to_string())
                },
                |window, app, result| match result {
                    Ok(path) => show_report_messages(
                        window,
                        app,
                        &[gdl_reports::backup_completed_message(&path)],
                    ),
                    Err(error) => show_report_messages(
                        window,
                        app,
                        &[gdl_reports::backup_failed_message(&error)],
                    ),
                },
            );
        }
        "scan-output" => {
            let folder = gdl_core::safe_expand_path(&snapshot.output_dir);
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::scan_output_tree_default(&folder)
                        .map(|scan| gdl_reports::format_scan_output_message(&scan))
                        .unwrap_or_else(|error| format!("Scan failed: {error}"))
                },
                |window, app, text| {
                    app.controller.append_log("[scan] output folder scanned");
                    window.set_message_title("Scan Output Folder".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        _ => return false,
    }
    true
}

/// Queue text loaded before the tool-dialog reference captures. The
/// PySide6 capture script assigns the same sample database before opening
/// screens 19-33, so the dialogs see real rows instead of an empty editor.
pub(crate) const SAMPLE_SCREEN_QUEUE: &str = "# Artist One
https://example.com/artist/one
https://example.com/artist/one
# Artist Two
gallery-dl -d \"downloads/ArtistTwo\" https://example.com/artist/two --range 1-5
https://www.instagram.com/p/ABC123/
";

/// Dedupe confirmation prompt (first ten duplicate groups, like the
/// controller's `remove_exact_duplicates`).
pub(crate) fn dedupe_confirm_prompt(jobs: &[DownloadJob], indonesian: bool) -> String {
    let groups = gdl_queue::exact_duplicate_groups(jobs);
    let remove_count: usize = groups.iter().map(|group| group.len() - 1).sum();
    let mut prompt = if indonesian {
        format!(
            "Ditemukan {remove_count} duplikat persis dalam {} grup. Kemunculan pertama akan dipertahankan.\n\n",
            groups.len()
        )
    } else {
        format!(
            "Found {remove_count} exact duplicate(s) in {} group(s). The first occurrence of each job will be kept.\n\n",
            groups.len()
        )
    };
    let mut lines = Vec::new();
    for group in groups.iter().take(10) {
        let rows = group
            .iter()
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "Rows {rows}: {}",
            gdl_core::redact_sensitive_text(&jobs[group[0]].url)
        ));
    }
    if groups.len() > 10 {
        lines.push(format!("... {} more group(s)", groups.len() - 10));
    }
    prompt.push_str(&lines.join("\n"));
    prompt
}

/// Command Preview body (Python `SystemToolsMixin.command_preview`):
/// `#N [service] <quoted argv>` per job, at most 50 rows, then a `... N more`
/// line. Errors are shown as `#N: ERROR: <message>`.
pub(crate) fn command_preview_screen_text(app: &App) -> String {
    let mut lines = Vec::new();
    for (index, job) in app.controller.jobs.iter().take(50).enumerate() {
        match gdl_worker::build_command(
            &app.controller.gdl_cmd,
            app.controller.config_path.as_deref(),
            &app.controller.output_dir,
            &app.controller.cookies_browser,
            app.controller.retries_setting,
            "",
            job,
            &app.controller.service_policy,
        ) {
            Ok(argv) => lines.push(format!(
                "#{} [{}] {}",
                index + 1,
                job.service,
                gdl_tools::system_tools::command_preview(&argv)
            )),
            Err(error) => lines.push(format!(
                "#{}: ERROR: {}",
                index + 1,
                gdl_core::redact_sensitive_text(&error)
            )),
        }
    }
    command_preview_message(lines, app.controller.jobs.len())
}

/// Assemble the Command Preview message from per-job lines.
fn command_preview_message(lines: Vec<String>, job_count: usize) -> String {
    let mut lines = lines;
    if job_count > 50 {
        lines.push(format!("... {} more", job_count - 50));
    }
    format!(
        "Final commands that will be executed:\n\n{}",
        lines.join("\n")
    )
}

/// Dry-run Validator body (Python `AdvancedToolsMixin.dry_run_validator`):
/// checked/problem counts, the first 80 problems and the first 40 previews
/// (each preview keeps 14 quoted argv items).
pub(crate) fn dry_run_screen_text(app: &App) -> (String, bool) {
    let mut errors: Vec<String> = Vec::new();
    let mut previews: Vec<String> = Vec::new();
    for (index, job) in app.controller.jobs.iter().enumerate() {
        match gdl_worker::build_command(
            &app.controller.gdl_cmd,
            app.controller.config_path.as_deref(),
            &app.controller.output_dir,
            &app.controller.cookies_browser,
            app.controller.retries_setting,
            "",
            job,
            &app.controller.service_policy,
        ) {
            Ok(argv) => {
                if argv.is_empty() {
                    errors.push(format!("#{}: empty command", index + 1));
                }
                if !job.is_command
                    && !job.url.starts_with("http://")
                    && !job.url.starts_with("https://")
                    && !job.url.starts_with("oauth:")
                {
                    errors.push(format!("#{}: no HTTP/HTTPS URL detected", index + 1));
                }
                previews.push(format!(
                    "#{}: {}",
                    index + 1,
                    argv.iter()
                        .take(14)
                        .map(
                            |part| gdl_tools::system_tools::command_preview(std::slice::from_ref(
                                part
                            ))
                        )
                        .collect::<Vec<_>>()
                        .join(" ")
                ));
            }
            Err(error) => errors.push(format!(
                "#{}: {}",
                index + 1,
                gdl_core::redact_sensitive_text(&error)
            )),
        }
    }
    let body = dry_run_message(&errors, &previews, app.controller.jobs.len());
    (body, errors.is_empty())
}

/// Assemble the Dry-run Validator message from the collected problems and
/// previews (Python keeps the first 80 problems and 40 previews).
fn dry_run_message(errors: &[String], previews: &[String], checked: usize) -> String {
    let mut body = format!("Checked rows: {checked}\nProblems: {}\n\n", errors.len());
    if !errors.is_empty() {
        body.push_str("Problems:\n");
        body.push_str(
            &errors
                .iter()
                .take(80)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
        );
        body.push_str("\n\n");
    }
    body.push_str("Preview:\n");
    body.push_str(
        &previews
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
    body
}

/// Health Check body (Python `SystemToolsMixin.health_check`): one line per
/// check with `[OK]`/`[WARNING]`/`[ERROR]`/`[INFO]` prefixes.
pub(crate) fn health_check_screen_text(app: &App) -> String {
    let ind = app.controller.ui_is_indonesian();
    let mut checks: Vec<String> = Vec::new();
    let gdl = app.controller.gdl_cmd.trim();
    if gdl_core::command_executable_available(Some(gdl)) {
        checks.push(format!("[OK] gallery-dl command: {gdl}"));
    } else if !gdl.is_empty() {
        checks.push(format!(
            "[ERROR] gallery-dl command cannot be executed: {gdl}"
        ));
    } else {
        checks.push("[ERROR] gallery-dl command not found".to_owned());
    }
    match app.controller.config_path.as_deref() {
        Some(path) => {
            let cfg = gdl_core::safe_expand_path(path);
            if cfg.is_file() {
                let is_json = cfg
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
                if is_json {
                    let parsed = std::fs::read_to_string(&cfg)
                        .map_err(|error| error.to_string())
                        .and_then(|text| gdl_tools::system_tools::validate_config_text(&text));
                    match parsed {
                        Ok(_) => checks.push(format!("[OK] config JSON valid: {}", cfg.display())),
                        Err(error) => checks.push(format!(
                            "[WARNING] config exists but JSON is invalid: {} | {error}",
                            cfg.display()
                        )),
                    }
                } else {
                    checks.push(format!(
                        "[WARNING] config exists, but is not JSON: {}",
                        cfg.display()
                    ));
                }
            } else if cfg.exists() {
                checks.push(format!(
                    "[ERROR] config path is not a file: {}",
                    cfg.display()
                ));
            } else {
                checks.push(format!(
                    "[WARNING] config file does not exist yet: {}",
                    cfg.display()
                ));
                checks.push(format!(
                    "   {}",
                    if ind {
                        "Gunakan Perancang Download atau Buka/Buat Config."
                    } else {
                        "Use Download Composer or Open/Create Config."
                    }
                ));
            }
        }
        None => checks.push(
            if ind {
                "[WARNING] config belum terdeteksi"
            } else {
                "[WARNING] config not detected"
            }
            .to_owned(),
        ),
    }
    let out_text = app.controller.output_dir.trim();
    let out = gdl_core::safe_expand_path(if out_text.is_empty() { "." } else { out_text });
    match std::fs::create_dir_all(&out) {
        Ok(()) => match gdl_reports::reports::disk_usage(&out) {
            Ok(usage) => checks.push(format!(
                "[OK] output dir: {} | free {} GB",
                out.display(),
                usage.free / (1024 * 1024 * 1024)
            )),
            Err(error) => checks.push(format!("[ERROR] output dir problem: {error}")),
        },
        Err(error) => checks.push(format!("[ERROR] output dir problem: {error}")),
    }
    checks.push(format!("[INFO] loaded jobs: {}", app.controller.jobs.len()));
    checks.join("\n")
}

/// Group/Sort Queue read-only summary (by service, then by tag).
pub(crate) fn group_sort_screen_text(jobs: &[DownloadJob]) -> String {
    let mut by_service: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_tag: BTreeMap<String, usize> = BTreeMap::new();
    for job in jobs {
        let service = if job.service.is_empty() {
            "-".to_owned()
        } else {
            job.service.clone()
        };
        *by_service.entry(service).or_insert(0) += 1;
        let tag = if job.tag.is_empty() {
            "untagged".to_owned()
        } else {
            job.tag.clone()
        };
        *by_tag.entry(tag).or_insert(0) += 1;
    }
    let counted = |map: BTreeMap<String, usize>| -> Vec<(String, usize)> {
        let mut rows: Vec<(String, usize)> = map.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        rows
    };
    let mut text = String::from("By service:\n");
    for (key, count) in counted(by_service) {
        text.push_str(&format!("- {key}: {count}\n"));
    }
    text.push_str("\nBy tag:\n");
    for (key, count) in counted(by_tag) {
        text.push_str(&format!("- {key}: {count}\n"));
    }
    text.push_str("\nUse the buttons below for actual sorting.");
    text
}

fn log_analyzer_screen_text(app: &App) -> String {
    let lines: Vec<&str> = app
        .controller
        .log
        .all_lines
        .iter()
        .map(String::as_str)
        .collect();
    let counts = gdl_reports::analyze_log_lines(&lines);
    gdl_reports::log_analyzer_text(&counts)
}

/// Fill the Qt-style screen dialog for one of the tool screens (19-33).
/// Called from the `--screen` bootstrap; the dialog itself lives in
/// `ui/tools.slint` (`ScreenDialog`).
pub(crate) fn open_screen_dialog(window: &AppWindow, app_arc: &Arc<Mutex<App>>, number: u8) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    app.controller.editor_text = SAMPLE_SCREEN_QUEUE.to_owned();
    let _ = app.controller.rebuild_from_text();
    window.set_commands_text(SAMPLE_SCREEN_QUEUE.into());
    // Parity captures: the Python references were generated in an
    // environment where `find_gallery_dl` resolved to the standalone
    // gallery-dl executable on PATH, so preview/health bodies showed
    // that path (screens 19/26/31).  Mirror the Python non-frozen
    // detection here (screen mode only; production keeps the bundled
    // engine command) so the captured text matches.
    if let Some(gallery_dl) = gdl_core::find_gallery_dl_on_path() {
        app.controller.gdl_cmd = gallery_dl;
    }
    let indonesian = app.controller.ui_is_indonesian();
    let mut kind = 2;
    let title;
    let mut body = String::new();
    let mut icon = "info";
    let mut width = 600.0_f32;
    let mut height = 380.0_f32;
    let mut tab = 0;
    let mut big_header = false;
    match number {
        19 => {
            title = "Command Preview".to_owned();
            body = command_preview_screen_text(&app);
        }
        20 => {
            kind = 3;
            title = "Dedupe".to_owned();
            body = dedupe_confirm_prompt(&app.controller.jobs, indonesian);
            width = 500.0;
            height = 171.0;
        }
        21 | 22 => {
            kind = 7;
            title = "Options for the current queue".to_owned();
            tab = i32::from(number - 21);
            width = 950.0;
            height = 680.0;
        }
        23 => {
            kind = 4;
            title = "Service Rate Policy".to_owned();
            width = 620.0;
            height = 460.0;
        }
        24 => {
            kind = 5;
            title = "Retry Strategy".to_owned();
            width = 480.0;
            height = 360.0;
        }
        25 => {
            kind = 6;
            title = "Group/Sort Queue".to_owned();
            body = group_sort_screen_text(&app.controller.jobs);
            width = 560.0;
            height = 420.0;
        }
        26 => {
            title = "Dry-run Validator".to_owned();
            let (text, no_problems) = dry_run_screen_text(&app);
            body = text;
            if !no_problems {
                icon = "warning";
            }
        }
        27 => {
            title = "Log Analyzer".to_owned();
            body = log_analyzer_screen_text(&app);
        }
        28 => {
            title = "Dependency Helper".to_owned();
            body = gdl_reports::dependency_helper_text(&gdl_core::dependency_status());
        }
        29 => {
            title = "gallery-dl Archive Help".to_owned();
            body = gdl_reports::gallery_dl_archive_help_text().to_owned();
            width = 760.0;
            height = 560.0;
            big_header = true;
        }
        30 => {
            kind = 1;
            title = "Audit Mode".to_owned();
            body = "Audit Mode: ON".to_owned();
            width = 328.0;
            height = 84.0;
        }
        31 => {
            title = "Health Check".to_owned();
            body = health_check_screen_text(&app);
        }
        32 => {
            kind = 3;
            icon = "warning";
            title = "Config missing".to_owned();
            let path = app
                .controller
                .config_path
                .clone()
                .unwrap_or_else(|| "(not detected)".to_owned());
            body = format!("Create config file?\n{path}");
            width = 578.0;
            height = 171.0;
        }
        33 => {
            kind = 3;
            title = "Clear".to_owned();
            body = "Clear all URL/command input?".to_owned();
            width = 285.0;
            height = 131.0;
        }
        _ => return,
    }
    window.set_screen_dialog_title(title.into());
    window.set_screen_dialog_body(gdl_core::redact_sensitive_text(&body).into());
    window.set_screen_dialog_icon(icon.into());
    window.set_screen_dialog_width(width);
    window.set_screen_dialog_height(height);
    window.set_screen_dialog_tab(tab);
    window.set_screen_dialog_big_header(big_header);
    window.set_screen_dialog_kind(kind);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::DownloadJob;

    fn job(service: &str, tag: &str, url: &str) -> DownloadJob {
        DownloadJob {
            raw: url.to_owned(),
            is_command: false,
            url: url.to_owned(),
            service: service.to_owned(),
            ident: String::new(),
            dest: String::new(),
            tag: tag.to_owned(),
            notes: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn command_preview_message_keeps_python_header_and_overflow_line() {
        let text = command_preview_message(
            vec!["#1 [kemono] gallery-dl https://example.com/a".to_owned()],
            51,
        );
        assert_eq!(
            text,
            "Final commands that will be executed:\n\n#1 [kemono] gallery-dl https://example.com/a\n... 1 more"
        );
        let short = command_preview_message(vec!["#1: ERROR: boom".to_owned()], 1);
        assert_eq!(
            short,
            "Final commands that will be executed:\n\n#1: ERROR: boom"
        );
    }

    #[test]
    fn dry_run_message_counts_problems_and_caps_previews() {
        let errors = vec!["#1: no HTTP/HTTPS URL detected".to_owned()];
        let previews: Vec<String> = (1..=45).map(|n| format!("#{n}: cmd")).collect();
        let text = dry_run_message(&errors, &previews, 45);
        assert!(text.starts_with("Checked rows: 45\nProblems: 1\n\nProblems:\n#1: no HTTP/HTTPS URL detected\n\nPreview:\n"));
        assert!(text.contains("#40: cmd"));
        assert!(!text.contains("#41: cmd"));
        let clean = dry_run_message(&[], &["#1: ok".to_owned()], 1);
        assert_eq!(clean, "Checked rows: 1\nProblems: 0\n\nPreview:\n#1: ok");
    }

    #[test]
    fn sort_jobs_by_service_groups_service_then_tag() {
        let mut jobs = vec![
            job("reddit", "b", "u2"),
            job("kemono", "z", "u1"),
            job("kemono", "a", "u3"),
        ];
        sort_jobs_by_service(&mut jobs);
        assert_eq!(jobs[0].service, "kemono");
        assert_eq!(jobs[0].tag, "a");
        assert_eq!(jobs[2].service, "reddit");
    }

    #[test]
    fn sort_jobs_by_tag_groups_tag_then_service() {
        let mut jobs = vec![
            job("reddit", "z", "u2"),
            job("kemono", "a", "u1"),
            job("coomer", "a", "u3"),
        ];
        sort_jobs_by_tag(&mut jobs);
        assert_eq!(jobs[0].tag, "a");
        assert_eq!(jobs[0].service, "coomer");
        assert_eq!(jobs[2].tag, "z");
    }

    #[test]
    fn output_by_tag_rewrites_plain_url_rows() {
        let jobs = vec![
            DownloadJob {
                raw: "https://example.com/a".to_owned(),
                is_command: false,
                url: "https://example.com/a".to_owned(),
                service: "kemono".to_owned(),
                ident: String::new(),
                dest: String::new(),
                tag: "art".to_owned(),
                notes: String::new(),
                enabled: true,
            },
            DownloadJob {
                raw: "gallery-dl https://example.com/b".to_owned(),
                is_command: true,
                url: "https://example.com/b".to_owned(),
                service: "kemono".to_owned(),
                ident: String::new(),
                dest: String::new(),
                tag: "art".to_owned(),
                notes: String::new(),
                enabled: true,
            },
        ];
        let text = output_by_tag_text(&jobs, "C:/out");
        assert!(text.contains("gallery-dl -d \"C:/out/art\" https://example.com/a"));
        assert!(text.contains("gallery-dl https://example.com/b"));
    }

    #[test]
    fn output_by_tag_keeps_headers_and_explicit_destinations() {
        let mut first = job("site", "set one", "https://example.com/a");
        first.notes = "keep this note".to_owned();
        let mut second = job("site", "set one", "https://example.com/b");
        second.dest = "D:/chosen".to_owned();
        let text = output_by_tag_text(&[first, second], "D:/base");
        assert!(text.contains("# set one\n#@notes keep this note\ngallery-dl -d \"D:/base/set one\" https://example.com/a"));
        assert!(text.ends_with("https://example.com/b"));
        assert!(!text.contains("D:/base/set one\" https://example.com/b"));
    }

    #[test]
    fn output_by_tag_sanitizes_untrusted_tags_before_building_paths() {
        let traversal = job("site", "../../../../Windows/Temp", "https://example.com/a");
        let dot = job("site", "..", "https://example.com/b");
        let text = output_by_tag_text(&[traversal, dot], "D:/out");
        assert!(text.contains("D:/out/_.._.._.._Windows_Temp"), "{text}");
        assert!(text.contains("D:/out/untagged"), "{text}");
        assert!(!text.contains("D:/out/../../"), "{text}");
    }

    #[test]
    fn output_by_tag_preserves_the_selected_root_directory() {
        let jobs = [job("site", "art", "https://example.com/a")];
        let text = output_by_tag_text(&jobs, "/");
        let parsed = gdl_core::parse_text_database(&text).expect("generated queue");
        assert_eq!(parsed[0].dest, "/art");
    }

    #[test]
    fn dry_run_uses_the_command_builder_and_reports_empty_urls() {
        let valid = job("site", "", "https://example.com/a");
        assert!(
            validate_dry_run_job(
                &valid,
                "gallery-dl",
                None,
                "./downloads",
                "none",
                0,
                &BTreeMap::new()
            )
            .is_ok()
        );
        let empty = job("", "", "");
        assert_eq!(
            validate_dry_run_job(&empty, "gallery-dl", None, "", "none", 0, &BTreeMap::new()),
            Err("URL is empty".to_owned())
        );
        assert!(validate_dry_run_job(&valid, "", None, "", "none", 0, &BTreeMap::new()).is_err());
    }

    #[test]
    fn sample_screen_queue_parses_into_four_jobs() {
        let jobs = gdl_core::parse_text_database(SAMPLE_SCREEN_QUEUE).expect("sample queue parses");
        assert_eq!(jobs.len(), 4);
        assert_eq!(jobs[0].tag, "Artist One");
        assert!(!jobs[3].is_command);
    }

    #[test]
    fn dedupe_prompt_lists_the_first_duplicate_group() {
        let jobs = vec![
            job("site", "", "https://example.com/a"),
            job("site", "", "https://example.com/a"),
            job("site", "", "https://example.com/b"),
        ];
        let prompt = dedupe_confirm_prompt(&jobs, false);
        assert!(
            prompt.contains("Found 1 exact duplicate(s) in 1 group(s)"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Rows 1, 2: https://example.com/a"),
            "{prompt}"
        );
        let indonesian = dedupe_confirm_prompt(&jobs, true);
        assert!(
            indonesian.contains("Ditemukan 1 duplikat persis dalam 1 grup."),
            "{indonesian}"
        );
    }

    #[test]
    fn group_sort_text_counts_services_and_tags() {
        let jobs = vec![
            job("kemono", "set a", "https://example.com/a"),
            job("kemono", "set a", "https://example.com/b"),
            job("reddit", "", "https://example.com/c"),
        ];
        let text = group_sort_screen_text(&jobs);
        assert!(
            text.starts_with("By service:\n- kemono: 2\n- reddit: 1\n"),
            "{text}"
        );
        assert!(
            text.contains("\nBy tag:\n- set a: 2\n- untagged: 1\n"),
            "{text}"
        );
        assert!(
            text.ends_with("\nUse the buttons below for actual sorting."),
            "{text}"
        );
    }
}
