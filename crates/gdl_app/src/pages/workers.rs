//! Workers page: worker-row model for the WORKERS tab.

use slint::{ModelRc, VecModel};

use crate::app::AppWindow;
use crate::app::{App, WorkerRowData, status_color};

/// Build the worker-row model (the `refresh` block for WORKERS).
pub(crate) fn build_worker_model(window: &AppWindow, app: &App) {
    let controller = &app.controller;
    let worker_rows: Vec<WorkerRowData> = controller
        .worker_rows
        .iter()
        .map(|row| WorkerRowData {
            worker: row.label.clone().into(),
            status: row.status.clone().into(),
            link: row.detail.clone().into(),
            status_color: status_color(&row.status),
        })
        .collect();
    window.set_worker_model(ModelRc::new(VecModel::from(worker_rows)));
}
