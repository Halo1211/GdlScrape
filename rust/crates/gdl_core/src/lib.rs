//! Shared, GUI-independent core functionality ported from `gallery_dl_app`.
pub mod command;
pub mod fsutil;
pub mod misc;
pub mod models;
pub mod parse;
pub mod redact;

pub use command::{
    is_gallery_dl_invocation, quote_arg_for_preview, split_command, strip_gallery_dl_invocation,
};
pub use fsutil::{human_size, read_text_safely, safe_expand_path, unique_path};
pub use misc::{is_false_value, normalize_process_return_code, safe_bool, safe_filename, safe_int};
pub use models::{DownloadJob, JobResult};
pub use parse::{
    extract_destination, find_exact_duplicate_groups, parse_line, parse_text_database,
    parse_url_meta,
};
pub use redact::{REDACTED, is_sensitive_option_key, redact_sensitive_argv, redact_sensitive_text};
