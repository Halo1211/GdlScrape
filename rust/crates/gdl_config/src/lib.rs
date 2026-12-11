//! Configuration transformations and starter data ported from `gallery_dl_app`.
pub mod config_examples;
pub mod config_helper;
pub mod config_maker;
pub mod postprocessor_config;
mod py_expr;

pub use config_examples::{ConfigExample, EXAMPLES, OFFICIAL_EXAMPLE};
pub use config_helper::{ConfigAdvice, config_helper_text, inspect_config, parse_config_json};
pub use config_maker::{
    ConfigPath, ConfigPathPart, apply_config_delta, config_changes, config_path_value,
    contains_config_secrets, edit_config_path, filename_example, installed_page_types,
    installed_site_catalog, resolve_config_path, validate_config_path,
};
pub use postprocessor_config::{postprocessor_options, resolved_postprocessor_action};
