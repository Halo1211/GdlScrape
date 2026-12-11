pub fn is_false_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "n" | "off" | "disabled"
    )
}
pub fn safe_bool(value: Option<&str>, default: bool) -> bool {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "true" | "yes" | "y" | "on" | "enabled") => true,
        Some("0" | "false" | "no" | "n" | "off" | "disabled" | "") => false,
        _ => default,
    }
}
pub fn safe_int(
    value: Option<&str>,
    default: i64,
    minimum: Option<i64>,
    maximum: Option<i64>,
) -> i64 {
    value
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map_or(default, |n| {
            n.max(minimum.unwrap_or(i64::MIN))
                .min(maximum.unwrap_or(i64::MAX))
        })
}
pub fn normalize_process_return_code(value: i64, default: i32) -> i32 {
    if value > i32::MAX as i64 {
        value as u32 as i32
    } else {
        i32::try_from(value).unwrap_or(default)
    }
}
pub fn safe_filename(name: &str) -> String {
    let mut s = name.trim().to_owned();
    for c in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
        s = s.replace(c, "_");
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(&stem.as_str())
    {
        s.insert(0, '_');
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn false_values_parse() {
        assert!(is_false_value(" disabled "));
        assert!(!is_false_value("yes"));
    }
    #[test]
    fn boolean_uses_default_for_unknown() {
        assert!(!safe_bool(Some("false"), true));
        assert!(safe_bool(None, true));
    }
    #[test]
    fn integers_are_bounded() {
        assert_eq!(safe_int(Some("42"), 0, Some(0), Some(10)), 10);
    }
    #[test]
    fn return_code_wraps_windows_status() {
        assert_eq!(normalize_process_return_code(0xC000013A, -1), -1073741510);
    }
    #[test]
    fn reserved_name_is_prefixed() {
        assert_eq!(safe_filename("CON"), "_CON");
    }
}
