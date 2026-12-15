//! Log page: log-filter items, canonical filter names and combo glue.

use std::sync::{Arc, Mutex};

use slint::{ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{App, refresh};

pub(crate) fn sync_log_filter_items(window: &AppWindow, workers: usize) {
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
