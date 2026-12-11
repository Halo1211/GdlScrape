//! Link recipe validation adapters backed by `gdl_links`.

/// Generate a recipe URL and redact sensitive text on error surfaces.
pub fn build_link(site: &str, mode: &str, target: &str) -> Result<String, String> {
    gdl_links::build_site_url(site, mode, target, &|_: &str| None)
        .map(|(url, _)| url)
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::build_link;

    #[test]
    fn invalid_link_recipe_returns_error_without_panicking() {
        assert!(build_link("unknown-site", "url", "not a URL").is_err());
    }
}
