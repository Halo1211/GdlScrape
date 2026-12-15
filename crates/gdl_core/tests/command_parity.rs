//! Parity with the Python command helpers in `core.py`.
//!
//! Fixtures come from `scripts/rust_parity/gen_command_cases.py`, generated
//! separately on Windows and POSIX because `split_command` is platform
//! dependent. Cases where Python raised are only checked for "no panic".

use gdl_core::{
    append_extra_args_to_command, expand_gallery_dl_short_options, extract_destination,
    extract_url_from_tokens, gallery_dl_command_has_source, is_gallery_dl_invocation,
    normalize_destination_argv, quote_arg_for_preview, split_command, strip_gallery_dl_invocation,
    strip_wrapping_quotes,
};
use serde_json::Value;

#[cfg(windows)]
const FIXTURE: &str = include_str!("fixtures/command_cases_windows.json");
#[cfg(not(windows))]
const FIXTURE: &str = include_str!("fixtures/command_cases_posix.json");

fn section(name: &str) -> Vec<Value> {
    let data: Value = serde_json::from_str(FIXTURE).expect("fixture parses");
    data[name].as_array().expect("fixture section").clone()
}

fn s(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("array")
        .iter()
        .map(|x| s(x).to_owned())
        .collect()
}

fn check<F: Fn(&Value) -> Value>(name: &str, f: F) {
    let all = section(name);
    let mut failures = Vec::new();
    for case in &all {
        let got = f(&case[0]);
        match case[1].get("ok") {
            Some(expected) if &got != expected => failures.push(format!(
                "input:    {}\nexpected: {}\ngot:      {}",
                case[0], expected, got
            )),
            _ => {}
        }
    }
    assert!(
        failures.is_empty(),
        "{name}: {} of {} cases differ from Python\n\n{}",
        failures.len(),
        all.len(),
        failures
            .into_iter()
            .take(12)
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

#[test]
fn split_command_matches_python() {
    check("split_command", |v| Value::from(split_command(s(v))));
}

#[test]
fn strip_wrapping_quotes_matches_python() {
    check("strip_wrapping_quotes", |v| {
        Value::from(strip_wrapping_quotes(s(v)))
    });
}

#[test]
fn quote_arg_for_preview_matches_python() {
    check("quote_arg_for_preview", |v| {
        Value::from(quote_arg_for_preview(s(v)))
    });
}

#[test]
fn expand_short_options_matches_python() {
    check("expand_gallery_dl_short_options", |v| {
        Value::from(expand_gallery_dl_short_options(&strings(v)))
    });
}

#[test]
fn normalize_destination_matches_python() {
    check("normalize_destination_argv", |v| {
        Value::from(normalize_destination_argv(&strings(v)))
    });
}

#[test]
fn invocation_detection_matches_python() {
    check("is_gallery_dl_invocation", |v| {
        Value::from(is_gallery_dl_invocation(&strings(v)))
    });
    check("strip_gallery_dl_invocation", |v| {
        Value::from(strip_gallery_dl_invocation(&strings(v)))
    });
}

#[test]
fn url_and_source_detection_matches_python() {
    check("extract_url_from_tokens", |v| {
        Value::from(extract_url_from_tokens(&strings(v), "FALLBACK"))
    });
    check("gallery_dl_command_has_source", |v| {
        Value::from(gallery_dl_command_has_source(&strings(v)))
    });
}

#[test]
fn extract_destination_matches_python() {
    check("extract_destination", |v| {
        Value::from(extract_destination(&strings(v)))
    });
}

#[test]
fn append_extra_args_matches_python() {
    check("append_extra_args_to_command", |v| {
        Value::from(append_extra_args_to_command(s(v), "-o x=1 --verbose"))
    });
}

/// The pure-Rust emulation must agree with the real Windows API, so behavior
/// stays the same when the emulation is used.
#[cfg(windows)]
#[test]
fn emulated_windows_parser_matches_native_api() {
    check("split_command", |v| {
        let text = s(v).trim();
        if text.is_empty() {
            return Value::from(Vec::<String>::new());
        }
        Value::from(gdl_core::windows_cmdline_to_argv(text))
    });
}
