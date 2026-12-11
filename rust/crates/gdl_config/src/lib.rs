//! Configuration transformations and starter data ported from `gallery_dl_app`.
pub mod config_examples;
pub mod postprocessor_config;

pub use config_examples::{ConfigExample, EXAMPLES, OFFICIAL_EXAMPLE};
pub use postprocessor_config::{postprocessor_options, resolved_postprocessor_action};
