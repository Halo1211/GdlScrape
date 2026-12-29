//! Application paths and managed-runtime locations from `management.py`.
//!
//! The Python module derives these from `APP_DIR` at import time. The Rust
//! port keeps them as functions so tests can use a temporary application
//! directory instead of the real home directory.

use std::io;
use std::path::{Path, PathBuf};

/// `SECURE_RUNTIME_DIR = APP_DIR / "runtime"`.
pub fn secure_runtime_dir_in(app_dir: &Path) -> PathBuf {
    app_dir.join(gdl_core::APP_RUNTIME_DIR)
}

/// `MANAGED_VENV_DIR = SECURE_RUNTIME_DIR / "gallery-dl-venv"`.
pub fn managed_venv_dir_in(app_dir: &Path) -> PathBuf {
    secure_runtime_dir_in(app_dir).join("gallery-dl-venv")
}

/// `ACCOUNT_CACHE_DIR = APP_DIR / "account-cache"`.
pub fn account_cache_dir_in(app_dir: &Path) -> PathBuf {
    app_dir.join("account-cache")
}

/// `SECURE_RUNTIME_DIR` under the real application-data directory.
pub fn secure_runtime_dir() -> io::Result<PathBuf> {
    Ok(secure_runtime_dir_in(&gdl_core::app_data_dir()?))
}

/// `MANAGED_VENV_DIR` under the real application-data directory.
pub fn managed_venv_dir() -> io::Result<PathBuf> {
    Ok(managed_venv_dir_in(&gdl_core::app_data_dir()?))
}

/// `ACCOUNT_CACHE_DIR` under the real application-data directory.
pub fn account_cache_dir() -> io::Result<PathBuf> {
    Ok(account_cache_dir_in(&gdl_core::app_data_dir()?))
}

/// `HISTORY_FILE = APP_DIR / "job_history.jsonl"` (default JSONL migration
/// source of `FeatureStore.migrate_jsonl_history`).
pub fn legacy_history_path() -> io::Result<PathBuf> {
    Ok(gdl_core::app_data_dir()?.join("job_history.jsonl"))
}

/// `_managed_python`: interpreter inside the managed virtual environment.
pub fn managed_python(venv_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        venv_dir.join("Scripts").join("python.exe")
    } else {
        venv_dir.join("bin").join("python")
    }
}

/// `_managed_gallery_dl`: gallery-dl executable inside the managed venv.
pub fn managed_gallery_dl(venv_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        venv_dir.join("Scripts").join("gallery-dl.exe")
    } else {
        venv_dir.join("bin").join("gallery-dl")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_nest_under_the_application_directory() {
        let app = Path::new("C:/data/app");
        assert_eq!(secure_runtime_dir_in(app), Path::new("C:/data/app/runtime"));
        assert_eq!(
            managed_venv_dir_in(app),
            Path::new("C:/data/app/runtime/gallery-dl-venv")
        );
        assert_eq!(
            account_cache_dir_in(app),
            Path::new("C:/data/app/account-cache")
        );
    }

    #[test]
    fn managed_executables_use_the_platform_layout() {
        let venv = Path::new("venv");
        if cfg!(windows) {
            assert_eq!(managed_python(venv), Path::new("venv/Scripts/python.exe"));
            assert_eq!(
                managed_gallery_dl(venv),
                Path::new("venv/Scripts/gallery-dl.exe")
            );
        } else {
            assert_eq!(managed_python(venv), Path::new("venv/bin/python"));
            assert_eq!(managed_gallery_dl(venv), Path::new("venv/bin/gallery-dl"));
        }
    }
}
