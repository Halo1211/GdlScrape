//! History page: history rows from the feature store plus the
//! Refresh/Clear actions.

use std::sync::{Arc, Mutex};

use gdl_store::FeatureStore;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{App, HistoryRow, spawn_and_post, status_color};

pub(crate) fn set_history_model(window: &AppWindow, app: &App, rows: Vec<HistoryRow>) {
    let _ = app;
    window.set_history_model(ModelRc::new(VecModel::from(rows)));
}

pub(crate) fn history_rows_from_store(store: &FeatureStore) -> Vec<HistoryRow> {
    let Ok(records) = store.list_history(500, "") else {
        return Vec::new();
    };
    records
        .iter()
        .map(|record| {
            let text = |keys: &[&str]| -> String {
                keys.iter()
                    .find_map(|key| record.get(*key).and_then(serde_json::Value::as_str))
                    .unwrap_or("-")
                    .to_owned()
            };
            let status = text(&["status"]);
            HistoryRow {
                time: text(&["occurred_at", "time"]).into(),
                status_color: status_color(&status),
                status: status.into(),
                service: text(&["service"]).into(),
                ident: text(&["item_id", "id"]).into(),
                url: text(&["url"]).into(),
            }
        })
        .collect()
}

pub(crate) fn handle_history_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    store: Option<Arc<FeatureStore>>,
) -> bool {
    match action {
        "history-refresh" => {
            if let Some(store) = store {
                let weak = window.as_weak();
                let app_for_done = Arc::clone(app_arc);
                std::thread::spawn(move || {
                    let rows = history_rows_from_store(&store);
                    let _post = slint::invoke_from_event_loop(move || {
                        if let (Some(window), Ok(app)) = (weak.upgrade(), app_for_done.lock()) {
                            set_history_model(&window, &app, rows);
                        }
                    });
                });
            }
        }
        "history-clear" => {
            let confirmation = app_arc
                .lock()
                .ok()
                .map(|app| Arc::clone(&app.confirm_state));
            if let Some(confirmation) = confirmation
                && !crate::app::lock(&confirmation).request(
                    if window.get_indonesian() {
                        "Hapus riwayat"
                    } else {
                        "Clear history"
                    },
                    if window.get_indonesian() {
                        "Hapus seluruh riwayat pekerjaan tersimpan?"
                    } else {
                        "Delete all saved job history?"
                    },
                )
            {
                return true;
            }
            if let Some(store) = store {
                spawn_and_post(
                    window,
                    app_arc,
                    move || store.clear_history().map_err(|e| e.to_string()),
                    |window, app, result| match result {
                        Ok(()) => {
                            app.controller.append_log("[history] cleared");
                            set_history_model(window, app, Vec::new());
                        }
                        Err(error) => {
                            app.controller
                                .append_log(&format!("[history] clear failed: {error}"));
                        }
                    },
                );
            }
        }
        _ => return false,
    }
    true
}
