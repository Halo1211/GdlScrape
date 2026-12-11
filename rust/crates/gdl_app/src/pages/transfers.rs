//! Transfers page: queue table model, search/filter/selection glue,
//! command preview and dedupe controller arms.

use std::sync::{Arc, Mutex};

use gdl_core::DownloadJob;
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

/// Numbered, redacted preview of the final commands (Command Preview).
pub(crate) fn build_preview_text(
    jobs: &[DownloadJob],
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
        });
    }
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
        refresh(window, &mut app, true);
    }
}

/// Row click: visible index -> real job index selection.
pub(crate) fn select_row(app_arc: &Arc<Mutex<App>>, visible_index: i32) {
    if visible_index < 0 {
        return;
    }
    if let Ok(mut app) = app_arc.lock()
        && let Some(real) = app.visible_map.get(visible_index as usize).copied()
    {
        app.controller.selection = std::collections::BTreeSet::from([real]);
    }
}

/// `preview` controller arm (Queue tools / Run quick tools).
pub(crate) fn preview_controller_action(
    window: &AppWindow,
    app: &mut App,
    snapshot: &ActionSnapshot,
) {
    let text = build_preview_text(
        &app.controller.jobs.clone(),
        &snapshot.output_dir,
        snapshot.indonesian,
    );
    app.controller.append_log("[preview] final commands shown");
    window.set_message_title("Preview".into());
    window.set_message_text(text.into());
    window.set_show_message(true);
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
}
