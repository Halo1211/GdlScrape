//! Transfers page: queue table model, search/filter/selection glue,
//! command preview and dedupe controller arms.

use std::sync::{Arc, Mutex};

use slint::{ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{ActionSnapshot, App, QueueRow, refresh, service_color, status_color};

pub(crate) fn canonical_queue_filter(value: &str) -> String {
    match value {
        "Semua" => "All".to_owned(),
        "Antre" => "Queued".to_owned(),
        "Berjalan" => "Running".to_owned(),
        "Selesai" => "Done".to_owned(),
        "Gagal" => "Failed".to_owned(),
        "Dihentikan" => "Stopped".to_owned(),
        "Dibatalkan" => "Cancelled".to_owned(),
        other => other.to_owned(),
    }
}

/// Inverse of [`canonical_queue_filter`] for the active UI language.
pub(crate) fn localized_queue_filter(value: &str, indonesian: bool) -> String {
    let canonical = canonical_queue_filter(value);
    if !indonesian {
        return canonical;
    }
    match canonical.as_str() {
        "All" => "Semua",
        "Queued" => "Antre",
        "Running" => "Berjalan",
        "Done" => "Selesai",
        "Failed" => "Gagal",
        "Stopped" => "Dihentikan",
        "Cancelled" => "Dibatalkan",
        _ => return canonical,
    }
    .to_owned()
}

/// Numbered, redacted preview of the final commands (Command Preview).
#[cfg(test)]
pub(crate) fn build_preview_text(
    jobs: &[gdl_core::DownloadJob],
    output_dir: &str,
    indonesian: bool,
) -> String {
    if jobs.is_empty() {
        return if indonesian {
            "Tidak ada URL atau command yang dimuat.".to_owned()
        } else {
            "No URL or command loaded.".to_owned()
        };
    }
    let mut lines = Vec::with_capacity(jobs.len() + 1);
    lines.push(format!(
        "{} ({}):",
        if indonesian {
            "Pratinjau command final"
        } else {
            "Final command preview"
        },
        jobs.len()
    ));
    for (index, job) in jobs.iter().enumerate() {
        let shown = if job.is_command || job.raw != job.url {
            job.raw.clone()
        } else {
            format!("gallery-dl -d {output_dir} {}", job.url)
        };
        lines.push(format!(
            "{}. {}",
            index + 1,
            gdl_core::redact_sensitive_text(&shown)
        ));
    }
    lines.join("\n")
}

pub(crate) fn build_final_preview_text(app: &App, indonesian: bool) -> String {
    if app.controller.jobs.is_empty() {
        return if indonesian {
            "Tidak ada URL atau command yang dimuat."
        } else {
            "No URL or command loaded."
        }
        .to_owned();
    }
    let mut lines = vec![format!(
        "{} ({}):",
        if indonesian {
            "Pratinjau command final"
        } else {
            "Final command preview"
        },
        app.controller.jobs.len()
    )];
    for (index, job) in app.controller.jobs.iter().take(50).enumerate() {
        let result = gdl_worker::build_command(
            &app.controller.gdl_cmd,
            app.controller.config_path.as_deref(),
            &app.controller.output_dir,
            &app.controller.cookies_browser,
            app.controller.retries_setting,
            "",
            job,
            &app.controller.service_policy,
        );
        match result {
            Ok(argv) => lines.push(format!(
                "{}. {}",
                index + 1,
                gdl_core::redact_sensitive_text(&gdl_tools::system_tools::command_preview(&argv))
            )),
            Err(error) => lines.push(format!(
                "{}. ERROR: {}",
                index + 1,
                gdl_core::redact_sensitive_text(&error)
            )),
        }
    }
    if app.controller.jobs.len() > 50 {
        lines.push(format!("… {} more row(s)", app.controller.jobs.len() - 50));
    }
    lines.join("\n")
}

/// Build the visible queue-row model (the `refresh` block for TRANSFERS).
pub(crate) fn build_queue_model(window: &AppWindow, app: &mut App) {
    let controller = &app.controller;
    app.visible_map.clear();
    let mut queue_rows: Vec<QueueRow> = Vec::new();
    for (index, job) in controller.jobs.iter().enumerate() {
        if controller.row_hidden(index) {
            continue;
        }
        app.visible_map.push(index);
        let status = controller.row_status(index).unwrap_or("queued").to_owned();
        queue_rows.push(QueueRow {
            num: (index + 1).to_string().into(),
            service: job.service.clone().into(),
            ident: job.ident.clone().into(),
            dest: job.dest.clone().into(),
            tag: job.tag.clone().into(),
            status: status.clone().into(),
            stats: controller.row_stats(index).unwrap_or("-").to_owned().into(),
            status_color: status_color(&status),
            service_color: service_color(&job.service),
            selected: controller.selection.contains(&index),
        });
    }
    // A filtered-out model can leave the anchor past the end; a later
    // shift-click would then silently do nothing.
    if app
        .selection_anchor
        .is_some_and(|anchor| anchor >= app.visible_map.len())
    {
        app.selection_anchor = None;
    }
    let selected_row = controller
        .selection
        .iter()
        .next()
        .and_then(|selected| app.visible_map.iter().position(|index| index == selected));
    if selected_row.is_none() && !controller.selection.is_empty() {
        app.controller.selection.clear();
    }
    window.set_selected_row(selected_row.map_or(-1, |position| position as i32));
    window.set_queue_model(ModelRc::new(VecModel::from(queue_rows)));
}

/// Search-box edits: filter the visible rows (dashboard `apply_queue_filter`).
pub(crate) fn on_search_edited(window: &AppWindow, app_arc: &Arc<Mutex<App>>, text: &str) {
    if let Ok(mut app) = app_arc.lock() {
        app.controller.search_text = text.to_owned();
        app.controller.apply_queue_filter(None);
        app.models_dirty = true;
        refresh(window, &mut app, true);
    }
}

/// Queue-filter combo selection.
pub(crate) fn apply_queue_filter_value(window: &AppWindow, app_arc: &Arc<Mutex<App>>, value: &str) {
    if let Ok(mut app) = app_arc.lock() {
        app.controller.queue_filter = canonical_queue_filter(value);
        app.controller.apply_queue_filter(None);
        app.models_dirty = true;
        // The combo is bound one-way from this window property; mirror the
        // pick so the label does not snap back to the previous filter.
        window.set_queue_filter_value(value.into());
        refresh(window, &mut app, true);
    }
}

pub(crate) fn select_row_with_modifiers(
    app_arc: &Arc<Mutex<App>>,
    visible_index: i32,
    control: bool,
    shift: bool,
    right_click: bool,
) {
    if visible_index < 0 {
        return;
    }
    if let Ok(mut app) = app_arc.lock()
        && app.visible_map.get(visible_index as usize).is_some()
    {
        let Some(updated) = updated_selection(
            &app.controller.selection,
            &app.visible_map,
            app.selection_anchor,
            visible_index as usize,
            control,
            shift,
            right_click,
        ) else {
            return;
        };
        app.controller.selection = updated;
        // Row highlight comes from the rebuilt model, so mark it dirty:
        // otherwise the selection is invisible until an unrelated event
        // rebuilds the table.
        app.models_dirty = true;
        if !shift && !right_click {
            app.selection_anchor = Some(visible_index as usize);
        }
    }
}

fn updated_selection(
    current: &std::collections::BTreeSet<usize>,
    visible: &[usize],
    anchor: Option<usize>,
    index: usize,
    control: bool,
    shift: bool,
    right_click: bool,
) -> Option<std::collections::BTreeSet<usize>> {
    let real = *visible.get(index)?;
    if right_click && current.contains(&real) {
        return None;
    }
    let mut selected = current.clone();
    if shift {
        let anchor = anchor.unwrap_or(index);
        let start = anchor.min(index);
        let end = anchor.max(index);
        selected = visible.get(start..=end)?.iter().copied().collect();
    } else if control {
        if !selected.insert(real) {
            selected.remove(&real);
        }
    } else {
        selected = std::collections::BTreeSet::from([real]);
    }
    Some(selected)
}

/// `preview` controller arm (Queue tools / Run quick tools).
pub(crate) fn preview_controller_action(
    window: &AppWindow,
    app: &mut App,
    snapshot: &ActionSnapshot,
) {
    if app.controller.active_workers == 0 {
        app.controller.rebuild_from_text();
    }
    let text = build_final_preview_text(app, snapshot.indonesian);
    app.controller.append_log("[preview] final commands shown");
    window.set_message_title("Preview".into());
    window.set_message_text(text.into());
    window.set_show_message(true);
}

/// Queue-table context-menu actions (screen 06, `show_queue_context_menu`
/// in queue_controller.py).  Returns the clipboard text for the two copy
/// actions; every other action is applied to the controller directly and
/// reports through the queued `QueueServices` messages like Python.
pub(crate) fn apply_queue_context_action(
    controller: &mut gdl_queue::QueueController,
    action: &str,
) -> Option<String> {
    match action {
        "queue-copy-url" => controller.copy_selected_url(),
        "queue-copy-command" => controller.copy_selected_command(),
        "queue-open-destination" => {
            controller.open_selected_destination();
            None
        }
        "queue-retry-selected" => {
            controller.retry_selected();
            None
        }
        "cancel-row" => {
            controller.cancel_selected();
            None
        }
        "queue-move-up" => {
            controller.move_selected(-1);
            None
        }
        "queue-move-down" => {
            controller.move_selected(1);
            None
        }
        "queue-move-top" => {
            controller.move_selected_top();
            None
        }
        "queue-move-bottom" => {
            controller.move_selected_bottom();
            None
        }
        "queue-delete-selected" => {
            controller.delete_selected();
            None
        }
        _ => None,
    }
}

/// `queue-context` controller arm: run the action, write any copy text to
/// the clipboard, and mirror a rewritten editor (move/delete resync the
/// editor from the jobs, like `sync_editor_from_jobs`) back to the widget.
pub(crate) fn queue_context_controller_action(
    window: &AppWindow,
    app: &mut App,
    action: &str,
    snapshot: &ActionSnapshot,
) {
    let clipboard_text = apply_queue_context_action(&mut app.controller, action);
    if let Some(text) = clipboard_text
        && let Err(error) = crate::pages::composer::copy_to_clipboard(&text)
    {
        app.controller
            .append_log(&format!("[queue] clipboard copy failed: {error}"));
    }
    if app.controller.editor_text != snapshot.editor_text {
        window.set_commands_text(app.controller.editor_text.clone().into());
        app.models_dirty = true;
    }
}

/// `dedupe` controller arm (Queue tools / Run quick tools).
pub(crate) fn dedupe_controller_action(window: &AppWindow, app: &mut App) {
    if app.controller.remove_exact_duplicates() {
        // `remove_exact_duplicates` already syncs the editor model
        // in the port; mirror the editor text back to the widget.
        window.set_commands_text(app.controller.editor_text.clone().into());
        app.models_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::DownloadJob;

    #[test]
    fn ctrl_shift_selection_and_right_click_preserve_group() {
        let visible = [3, 8, 10, 15];
        let first = updated_selection(&Default::default(), &visible, None, 1, false, false, false)
            .expect("valid row");
        let multi = updated_selection(&first, &visible, Some(1), 3, false, true, false)
            .expect("valid range");
        assert_eq!(multi, std::collections::BTreeSet::from([8, 10, 15]));
        let toggled =
            updated_selection(&multi, &visible, Some(1), 2, true, false, false).expect("valid row");
        assert_eq!(toggled, std::collections::BTreeSet::from([8, 15]));
        assert_eq!(
            updated_selection(&multi, &visible, Some(1), 3, false, false, true),
            None
        );
    }

    #[test]
    fn preview_redacts_secrets_and_numbers_rows() {
        let job = DownloadJob::new(
            "https://user:pass@example.com/a?access_token=secret-value",
            false,
            "https://user:pass@example.com/a?access_token=secret-value",
        );
        let text = build_preview_text(std::slice::from_ref(&job), "./downloads", false);
        assert!(text.starts_with("Final command preview (1):"));
        assert!(text.contains("1. gallery-dl -d ./downloads"), "{text}");
        assert!(!text.contains("secret-value"), "{text}");
        assert!(text.contains("***REDACTED***"), "{text}");
        assert_eq!(
            build_preview_text(&[], "./downloads", false),
            "No URL or command loaded."
        );
    }

    #[test]
    fn canonical_queue_filter_maps_indonesian_labels() {
        assert_eq!(canonical_queue_filter("Selesai"), "Done");
        assert_eq!(canonical_queue_filter("Cancelled"), "Cancelled");
    }

    fn controller_with_three_jobs() -> gdl_queue::QueueController {
        let mut controller = gdl_queue::QueueController::new();
        controller.editor_text = concat!(
            "https://example.com/a\n",
            "https://user:pass@example.com/b?access_token=secret-value\n",
            "https://example.com/c"
        )
        .to_owned();
        assert!(controller.rebuild_from_text());
        assert_eq!(controller.jobs.len(), 3);
        controller
    }

    fn job_urls(controller: &gdl_queue::QueueController) -> Vec<String> {
        controller.jobs.iter().map(|job| job.url.clone()).collect()
    }

    #[test]
    fn context_copy_url_joins_selected_urls_and_redacts_secrets() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[0, 1, 2]);
        let text = apply_queue_context_action(&mut controller, "queue-copy-url")
            .expect("copy URL returns clipboard text");
        assert!(text.starts_with("https://example.com/a\n"), "{text}");
        assert!(text.contains("https://example.com/c"), "{text}");
        // Python redacts before the text reaches the clipboard.
        assert!(!text.contains("secret-value"), "{text}");
        assert!(!text.contains("user:pass"), "{text}");
        assert!(text.contains("***REDACTED***"), "{text}");
    }

    #[test]
    fn context_copy_command_uses_the_raw_editor_line() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[1]);
        let text = apply_queue_context_action(&mut controller, "queue-copy-command")
            .expect("copy Command returns clipboard text");
        assert!(text.starts_with("https://"), "{text}");
        assert!(text.contains("example.com/b"), "{text}");
        assert!(!text.contains("secret-value"), "{text}");
        assert!(text.contains("***REDACTED***"), "{text}");
    }

    #[test]
    fn context_copy_without_selection_returns_nothing() {
        let mut controller = controller_with_three_jobs();
        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-copy-url"),
            None
        );
        assert_eq!(job_urls(&controller).len(), 3);
    }

    #[test]
    fn context_move_top_down_and_delete_reorder_jobs_and_editor() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[2]);
        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-move-top"),
            None
        );
        assert_eq!(job_urls(&controller)[0].as_str(), "https://example.com/c");
        assert_eq!(controller.selected_indices(), vec![0]);
        assert!(
            controller.editor_text.starts_with("https://example.com/c"),
            "{}",
            controller.editor_text
        );

        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-move-down"),
            None
        );
        assert_eq!(job_urls(&controller)[1].as_str(), "https://example.com/c");
        assert_eq!(controller.selected_indices(), vec![1]);

        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-delete-selected"),
            None
        );
        assert_eq!(controller.jobs.len(), 2);
        assert!(
            !job_urls(&controller)
                .iter()
                .any(|url| url == "https://example.com/c")
        );
        assert!(!controller.editor_text.contains("https://example.com/c"));
    }

    #[test]
    fn context_move_requires_exactly_one_selected_row() {
        let mut controller = controller_with_three_jobs();
        let before = job_urls(&controller).to_vec();
        controller.set_selection(&[0, 1]);
        apply_queue_context_action(&mut controller, "queue-move-up");
        assert_eq!(job_urls(&controller), before);
    }

    #[test]
    fn context_retry_is_blocked_while_a_run_is_active() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[0]);
        controller.active_workers = 1;
        let editor_before = controller.editor_text.clone();
        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-retry-selected"),
            None
        );
        assert_eq!(controller.jobs.len(), 3);
        assert_eq!(controller.editor_text, editor_before);
    }

    #[test]
    fn context_cancel_without_a_run_is_a_noop() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[0]);
        assert_eq!(
            apply_queue_context_action(&mut controller, "cancel-row"),
            None
        );
        assert_eq!(controller.jobs.len(), 3);
    }

    #[test]
    fn context_open_destination_without_a_folder_is_a_noop() {
        let mut controller = controller_with_three_jobs();
        controller.set_selection(&[0]);
        controller.output_dir = String::new();
        assert_eq!(
            apply_queue_context_action(&mut controller, "queue-open-destination"),
            None
        );
        assert_eq!(controller.jobs.len(), 3);
    }
}
