//! Log page: log-filter items, canonical filter names and combo glue.

use std::sync::{Arc, Mutex};

use slint::{ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{App, refresh};

pub(crate) fn sync_log_filter_items(window: &AppWindow, app: &mut App) {
    let workers = app.controller.worker_count_setting;
    let indonesian = window.get_indonesian();
    let mut items: Vec<slint::SharedString> = if indonesian {
        [
            "Semua",
            "Galat",
            "Peringatan",
            "Selesai",
            "Baris worker aktif",
        ]
    } else {
        ["All", "Error", "Warning", "Done", "Current worker lines"]
    }
    .iter()
    .map(|item| slint::SharedString::from(*item))
    .collect();
    for number in 1..=workers {
        items.push(format!("Worker {number}").into());
    }
    // Keep the displayed pick in the active language and drop a stale
    // "Worker N" filter when the worker count shrank.
    let current = window.get_log_filter_value().to_string();
    let canonical = canonical_log_filter(&current);
    let english = ["All", "Error", "Warning", "Done", "Current worker lines"];
    let localized = if indonesian {
        [
            "Semua",
            "Galat",
            "Peringatan",
            "Selesai",
            "Baris worker aktif",
        ]
    } else {
        english
    };
    let target = english
        .iter()
        .position(|mode| *mode == canonical)
        .map(|index| localized[index])
        .unwrap_or(canonical.as_str());
    let target = if items.iter().any(|item| item == target) {
        target.to_owned()
    } else {
        items[0].to_string()
    };
    if target != current {
        window.set_log_filter_value(target.clone().into());
    }
    // Keep the controller filter in step when the displayed pick was forced
    // (stale "Worker N" or a restored session), so the log is not filtered
    // by a mode the combo no longer shows.
    let effective = canonical_log_filter(&target);
    if effective != canonical {
        app.controller.log.filter_mode = effective;
        app.controller.refresh_log_view();
    }
    window.set_log_filter_items(ModelRc::new(VecModel::from(items)));
}

pub(crate) fn canonical_log_filter(value: &str) -> String {
    match value {
        "Semua" => "All".to_owned(),
        "Galat" => "Error".to_owned(),
        "Peringatan" => "Warning".to_owned(),
        "Selesai" => "Done".to_owned(),
        "Baris worker aktif" => "Current worker lines".to_owned(),
        other => other.to_owned(),
    }
}

/// Log-filter combo selection.
pub(crate) fn apply_log_filter_value(window: &AppWindow, app_arc: &Arc<Mutex<App>>, value: &str) {
    if let Ok(mut app) = app_arc.lock() {
        app.controller.log.filter_mode = canonical_log_filter(value);
        app.controller.refresh_log_view();
        // Mirror the pick: the combo reads this property one-way.
        window.set_log_filter_value(value.into());
        refresh(window, &mut app, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_log_filter_maps_indonesian_labels() {
        assert_eq!(canonical_log_filter("Galat"), "Error");
        assert_eq!(canonical_log_filter("Worker 2"), "Worker 2");
    }
}
