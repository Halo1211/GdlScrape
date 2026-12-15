//! Option/filter helpers extracted from the options tab in `management.py`
//! (`apply_option`, `apply_queue_arguments` and the visual filter apply).

use gdl_core::{
    append_extra_args_to_database_text, gallery_dl_option_value_count, parse_text_database,
    quote_arg_for_preview, split_command,
};

/// Build the extra argv text for one catalog option.
///
/// Mirrors the validation in `apply_option`: a required value must be present,
/// multi-value options must supply exactly the documented number of values,
/// and every part is quoted for the preview/queue text.
pub fn option_arguments(flag: &str, needs_value: bool, raw_value: &str) -> Result<String, String> {
    let raw_value = raw_value.trim();
    if needs_value && raw_value.is_empty() {
        return Err(format!("{flag} requires a value."));
    }
    let mut parts = vec![flag.to_owned()];
    let known_count = gallery_dl_option_value_count(flag);
    if needs_value || (!raw_value.is_empty() && known_count > 0) {
        let count = if known_count > 0 { known_count } else { 1 };
        let values: Vec<String> = if count > 1 {
            split_command(raw_value)
        } else {
            vec![raw_value.to_owned()]
        };
        if values.len() != count {
            return Err(format!(
                "{flag} requires {count} values. Quote values containing spaces."
            ));
        }
        parts.extend(values);
    }
    Ok(parts
        .iter()
        .map(|part| quote_arg_for_preview(part))
        .collect::<Vec<_>>()
        .join(" "))
}

/// Append `extra` to every job row of the queue text and re-validate it.
///
/// Returns the candidate text; on error the caller shows
/// `redact_sensitive_text(error)` and keeps the original text.
pub fn apply_queue_arguments(queue_text: &str, extra: &str) -> Result<String, String> {
    let candidate = append_extra_args_to_database_text(queue_text, extra);
    parse_text_database(&candidate)?;
    Ok(candidate)
}

/// `--filter` argument text for a built expression.
pub fn filter_arguments(expression: &str) -> String {
    format!("--filter {}", quote_arg_for_preview(expression))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_value_must_be_present() {
        assert_eq!(
            option_arguments("--limit", true, "  "),
            Err("--limit requires a value.".to_owned())
        );
    }

    #[test]
    fn single_value_option_is_quoted() {
        assert_eq!(
            option_arguments("--limit", true, "10").expect("option"),
            "--limit 10"
        );
        assert_eq!(
            option_arguments("--limit", true, "a b").expect("option"),
            format!("--limit {}", quote_arg_for_preview("a b"))
        );
    }

    #[test]
    fn multi_value_option_uses_shell_splitting() {
        assert_eq!(
            option_arguments("--print-to-file", true, "a.txt b.txt").expect("option"),
            "--print-to-file a.txt b.txt"
        );
        let error = option_arguments("--print-to-file", true, "only-one").expect_err("count");
        assert_eq!(
            error,
            "--print-to-file requires 2 values. Quote values containing spaces."
        );
    }

    #[test]
    fn unknown_flag_does_not_consume_a_stray_value() {
        assert_eq!(
            option_arguments("--simulate", false, "ignored").expect("option"),
            "--simulate"
        );
    }

    #[test]
    fn queue_arguments_are_appended_only_to_job_rows() {
        let queue = "# Project\nhttps://example.com/a\n\nhttps://example.com/b";
        assert_eq!(
            apply_queue_arguments(queue, "--simulate").expect("apply"),
            "# Project\nhttps://example.com/a --simulate\n\nhttps://example.com/b --simulate"
        );
    }

    #[test]
    fn invalid_queue_is_rejected() {
        let oversized = "x".repeat(gdl_core::MAX_COMMAND_LINE_CHARS + 1);
        assert!(apply_queue_arguments(&oversized, "--simulate").is_err());
    }

    #[test]
    fn filter_argument_quotes_the_expression() {
        let text = filter_arguments("width >= 1920 and artist == 'alice'");
        assert!(text.starts_with("--filter "), "{text}");
        assert!(text.contains("1920"));
    }
}
