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
            if !job.is_command
                && !job.tag.trim().is_empty()
                && job.raw == job.url
                && (job.dest.is_empty() || job.dest == "-")
            {
                let tag = gdl_core::safe_filename(job.tag.trim());
                let folder = if base.is_empty() {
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

pub(crate) fn tools_controller_action(
    window: &AppWindow,
    app: &mut App,
    action: &str,
    snapshot: &ActionSnapshot,
) {
    match action {
        "resume-unfinished" => {
            if app.controller.active_workers == 0 {
                app.controller.rebuild_from_text();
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
            app.controller.rebuild_from_text();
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
        "sort-service" => {
            if app.controller.active_workers > 0 {
                app.controller
                    .append_log("[queue] stop current download before sorting the queue.");
                window.set_message_title("Sort Queue".into());
                window.set_message_text("Stop current download before sorting the queue.".into());
                window.set_show_message(true);
                return;
            }
            app.controller.rebuild_from_text();
            sort_jobs_by_service(&mut app.controller.jobs);
            let text = gdl_core::jobs_to_database_text(&app.controller.jobs);
            app.controller.editor_text = text.clone();
            app.controller.rebuild_from_text();
            window.set_commands_text(text.into());
            app.controller.append_log("[queue] sorted by service");
            app.models_dirty = true;
        }
        "sort-tag" => {
            if app.controller.active_workers > 0 {
                app.controller
                    .append_log("[queue] stop current download before sorting the queue.");
                window.set_message_title("Sort Queue".into());
                window.set_message_text("Stop current download before sorting the queue.".into());
                window.set_show_message(true);
                return;
            }
            app.controller.rebuild_from_text();
            sort_jobs_by_tag(&mut app.controller.jobs);
            let text = gdl_core::jobs_to_database_text(&app.controller.jobs);
            app.controller.editor_text = text.clone();
            app.controller.rebuild_from_text();
            window.set_commands_text(text.into());
            app.controller.append_log("[queue] sorted by tag");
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
        "output-by-tag" => {
            let text = output_by_tag_text(&app.controller.jobs.clone(), &snapshot.output_dir);
            app.controller.editor_text = text.clone();
            app.controller.rebuild_from_text();
            window.set_commands_text(text.into());
            app.controller.append_log("[queue] output-by-tag applied");
            app.models_dirty = true;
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
                if app.controller.active_workers > 0 {
                    drop(app);
                    window.set_message_title("Output by Tag".into());
                    window.set_message_text(
                        "Stop the current download before changing the queue.".into(),
                    );
                    window.set_show_message(true);
                    return true;
                }
                app.controller.editor_text = snapshot.editor_text.clone();
                app.controller.rebuild_from_text();
                app.controller.jobs.clone()
            };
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
                            let count = jobs
                                .iter()
                                .filter(|job| {
                                    !job.is_command
                                        && !job.tag.trim().is_empty()
                                        && job.raw == job.url
                                        && (job.dest.is_empty() || job.dest == "-")
                                })
                                .count();
                            (text, count)
                        })
                },
                |window, app, candidate| {
                    let Some((text, count)) = candidate else {
                        return;
                    };
                    if count == 0 {
                        window.set_message_title("Output by Tag".into());
                        window.set_message_text(
                            "No tagged URL rows without an explicit destination were found.".into(),
                        );
                        window.set_show_message(true);
                        return;
                    }
                    app.pending_output_by_tag = Some(text);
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
            let target = app_dir
                .join("backups")
                .join(format!("app-data-backup-{}.zip", timestamp_slug_now()));
            let source = app_dir.clone();
            let backup_dir = app_dir.join("backups");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    gdl_reports::write_app_data_backup(&source, &backup_dir, &target, None)
                        .map(|()| target.clone())
                        .map_err(|error| error.to_string())
                },
                |window, app, result| match result {
                    Ok(path) => show_report_messages(
                        window,
                        app,
                        &[gdl_reports::backup_completed_message(&path)],
                    ),
                    Err(error) => {
                        app.controller
                            .append_log(&format!("[backup] failed: {error}"));
                    }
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
}
