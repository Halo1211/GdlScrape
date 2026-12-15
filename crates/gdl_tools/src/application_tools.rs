//! Non-GUI application summary helpers. Widget refresh/open actions remain GUI work.
use std::path::Path;

pub fn refresh(command: &str, config_path: Option<&Path>, output_dir: &Path) -> (bool, bool, bool) {
    (
        !command.trim().is_empty(),
        config_path.is_some_and(Path::is_file),
        output_dir.is_dir(),
    )
}

pub fn open_config_folder(config_path: Option<&Path>) -> Option<&Path> {
    config_path.and_then(Path::parent)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_reports_simple_state() {
        assert!(refresh("gallery-dl", None, Path::new(".")).0);
    }
    #[test]
    fn folder_is_parent() {
        assert_eq!(
            open_config_folder(Some(Path::new("x/config.json"))),
            Some(Path::new("x"))
        );
    }
}
