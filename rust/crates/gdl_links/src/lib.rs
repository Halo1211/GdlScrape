//! Link preparation helpers ported from the Python `url_builder` module.

pub mod url_builder;

pub use url_builder::{
    BOORU_V02_ROOTS, ExtractorFinder, ExtractorMatch, URL_MODE_LABELS, URL_RECIPE_MODES,
    UrlBuilderError, booru_v02_root, build_recipe_url, build_site_url, is_supported_recipe,
    url_mode_label, url_recipe_fields, url_recipe_hint, url_recipe_modes, validate_supported_url,
    validate_url_shape,
};
