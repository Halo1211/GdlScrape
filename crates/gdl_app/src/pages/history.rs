//! History page: history rows from the feature store plus the
//! Refresh/Clear actions.

use std::sync::{Arc, Mutex};

use gdl_store::FeatureStore;
use slint::{ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{App, HistoryRow, spawn_and_post, status_color};

#[derive(Default)]
pub(crate) struct HistoryRequests {
    generation: u64,
    clearing: bool,
}

impl HistoryRequests {
    pub(crate) fn is_clearing(&self) -> bool {
        self.clearing
    }
    fn begin_refresh(&mut self) -> Option<u64> {
        if self.clearing {
            return None;
        }
        self.generation += 1;
        Some(self.generation)
    }

    fn accepts(&self, generation: u64) -> bool {
        self.generation == generation && !self.clearing
    }

    fn begin_clear(&mut self) {
        self.generation += 1;
        self.clearing = true;
    }
}

fn set_history_model(window: &AppWindow, rows: Vec<HistoryRow>) {
    window.set_history_model(ModelRc::new(VecModel::from(rows)));
}

pub(crate) fn show_history_records(window: &AppWindow, records: &[serde_json::Value]) {
    set_history_model(window, history_rows(records));
}

pub(crate) fn refresh_history(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let Some((generation, request)) = app_arc.lock().ok().and_then(|mut app| {
        let generation = app.history_requests.begin_refresh()?;
        let request = app.persistence.as_ref()?.request(|store| {
            store
                .list_history(500, "")
                .map_err(|error| error.to_string())
        });
        Some((generation, request))
    }) else {
        return;
    };
    spawn_and_post(
        window,
        app_arc,
        move || request?.recv().map_err(|error| error.to_string())?,
        move |window, app, result| {
            if !app.history_requests.accepts(generation) {
                return;
            }
            match result {
                Ok(records) => set_history_model(window, history_rows(&records)),
                Err(error) => app
                    .controller
                    .append_log(&format!("[history] refresh failed: {error}")),
            }
        },
    );
}

fn history_rows(records: &[serde_json::Value]) -> Vec<HistoryRow> {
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
            if store.is_some() {
                refresh_history(window, app_arc);
            }
        }
        "history-clear" | "manage-history-clear" => {
            let request = {
                let Ok(mut app) = app_arc.lock() else {
                    return true;
                };
                let Some(worker) = app.persistence.clone() else {
                    return true;
                };
                if app.history_requests.clearing
                    || !crate::app::lock(&app.confirm_state).request(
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
                app.history_requests.begin_clear();
                worker.request(|store| store.clear_history().map_err(|error| error.to_string()))
            };
            spawn_and_post(
                window,
                app_arc,
                move || request?.recv().map_err(|error| error.to_string())?,
                |window, app, result| {
                    app.history_requests.clearing = false;
                    match result {
                        Ok(()) => {
                            app.controller.append_log("[history] cleared");
                            set_history_model(window, Vec::new());
                            app.manage.history.clear();
                            app.manage.history_status = "History cleared.".to_owned();
                        }
                        Err(error) => {
                            app.manage.history_status = format!(
                                "History clear failed: {}",
                                gdl_core::redact_sensitive_text(&error)
                            );
                            app.controller
                                .append_log(&format!("[history] clear failed: {error}"));
                        }
                    }
                    window.set_manage_history_rows(ModelRc::new(VecModel::from(
                        crate::pages::manage::history_rows(&app.manage)
                            .into_iter()
                            .map(Into::into)
                            .collect::<Vec<_>>(),
                    )));
                    window.set_manage_history_status(app.manage.history_status.as_str().into());
                },
            );
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::HistoryRequests;

    #[test]
    fn stale_history_refreshes_cannot_replace_a_newer_view_or_restore_cleared_rows() {
        let mut state = HistoryRequests::default();
        let first = state.begin_refresh().expect("startup refresh");
        let second = state.begin_refresh().expect("manual refresh");
        assert!(!state.accepts(first));
        assert!(state.accepts(second));
        state.begin_clear();
        assert!(!state.accepts(second));
        assert!(state.begin_refresh().is_none());
        state.clearing = false;
        assert!(!state.accepts(second));
    }
}
