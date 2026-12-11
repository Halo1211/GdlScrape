//! GUI-facing management helpers; persistence and policy live in `gdl_manage`
//! and `gdl_store`, with blocking operations kept out of Slint callbacks.

/// Account and schedule table headings, kept in the same order as Python.
pub fn management_tabs(indonesian: bool) -> [&'static str; 5] {
    if indonesian {
        [
            "Aplikasi dan File",
            "Library",
            "Jadwal",
            "URL Clipboard",
            "Akun / Login",
        ]
    } else {
        [
            "Application and Files",
            "Library",
            "Schedules",
            "Clipboard URLs",
            "Accounts / Login",
        ]
    }
}

/// Validate a profile's extractor category using the shared management policy.
pub fn validate_account_site(site: &str, catalog: &[String]) -> String {
    gdl_manage::account_site_error(site, catalog)
}

#[cfg(test)]
mod tests {
    use super::{management_tabs, validate_account_site};

    #[test]
    fn tab_labels_keep_python_order() {
        assert_eq!(
            management_tabs(false)[1..],
            ["Library", "Schedules", "Clipboard URLs", "Accounts / Login"]
        );
        assert_eq!(management_tabs(true)[1], "Library");
    }

    #[test]
    fn unknown_account_site_has_guidance() {
        assert!(validate_account_site("pixv", &["pixiv".to_owned()]).contains("pixiv"));
    }
}
