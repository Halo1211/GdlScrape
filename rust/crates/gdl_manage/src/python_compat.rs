//! Python-compatible conversions for values that cross the SQLite boundary.
//!
//! The Python management module repeatedly calls `str(value or "")`,
//! `int(value)` and `float(value)` on untrusted database cells. These helpers
//! reproduce those conversions for JSON-shaped values without panicking.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Current wall-clock time in seconds, like Python's `time.time()`.
pub fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// `bool(value)` for JSON-shaped Python values.
pub fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(unsigned) = number.as_u64() {
                unsigned.to_string()
            } else {
                let float = number.as_f64().unwrap_or(0.0);
                if float.fract() == 0.0 && float.abs() < 1e16 {
                    format!("{float:.1}")
                } else {
                    float.to_string()
                }
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => python_repr(value),
    }
}

fn repr_string(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python `repr(value)` for JSON-shaped values.
pub fn python_repr(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(python_repr)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, item)| format!("{}: {}", repr_string(key), python_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(text) => repr_string(text),
        other => scalar_text(other),
    }
}

/// Python `str(value)` for JSON-shaped values.
pub fn python_text(value: &Value) -> String {
    match value {
        Value::Array(_) | Value::Object(_) => python_repr(value),
        other => scalar_text(other),
    }
}

/// Python `str(value or "")`.
pub fn python_text_or_empty(value: &Value) -> String {
    if python_truthy(value) {
        python_text(value)
    } else {
        String::new()
    }
}

/// Python `int(text)` for a base-10 string (sign, surrounding whitespace and
/// single underscores between digits are accepted; saturation replaces
/// arbitrary precision).
fn parse_int_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => match trimmed.strip_prefix('+') {
            Some(rest) => (false, rest),
            None => (false, trimmed),
        },
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut magnitude: i128 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let digit = i128::from(c.to_digit(10)?);
        magnitude = magnitude.saturating_mul(10).saturating_add(digit);
        if magnitude > i128::from(i64::MAX) {
            magnitude = i128::from(i64::MAX) + 1;
        }
    }
    let signed = if negative { -magnitude } else { magnitude };
    Some(signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

/// Python `int(value)` for JSON-shaped values (`None` where Python raises).
pub fn python_int_value(value: &Value) -> Option<i64> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer)
            } else if let Some(unsigned) = number.as_u64() {
                i64::try_from(unsigned).ok()
            } else {
                number
                    .as_f64()
                    .filter(|float| float.is_finite())
                    .map(|float| float.trunc() as i64)
            }
        }
        Value::String(text) => parse_int_text(text),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// Python `float(text)` (underscores between digits are tolerated).
fn parse_float_text(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = trimmed.parse::<f64>() {
        return Some(value);
    }
    if trimmed.contains('_') {
        let cleaned: String = trimmed.chars().filter(|c| *c != '_').collect();
        return cleaned.parse::<f64>().ok();
    }
    None
}

/// Python `float(value)` for JSON-shaped values (`None` where Python raises).
pub fn python_float_value(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_float_text(text),
        Value::Array(_) | Value::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn truthiness_matches_python() {
        assert!(!python_truthy(&json!(null)));
        assert!(!python_truthy(&json!(0)));
        assert!(!python_truthy(&json!("")));
        assert!(!python_truthy(&json!([])));
        assert!(python_truthy(&json!(0.5)));
        assert!(python_truthy(&json!("x")));
    }

    #[test]
    fn text_conversion_matches_str() {
        assert_eq!(python_text(&json!(null)), "None");
        assert_eq!(python_text(&json!(true)), "True");
        assert_eq!(python_text(&json!(1000.0)), "1000.0");
        assert_eq!(python_text(&json!(["a", 1])), "['a', 1]");
        assert_eq!(python_text_or_empty(&json!(0)), "");
        assert_eq!(python_text_or_empty(&json!("tag")), "tag");
    }

    #[test]
    fn int_conversion_accepts_python_forms() {
        assert_eq!(python_int_value(&json!(7)), Some(7));
        assert_eq!(python_int_value(&json!(1.9)), Some(1));
        assert_eq!(python_int_value(&json!(true)), Some(1));
        assert_eq!(python_int_value(&json!(" 1_000 ")), Some(1000));
        assert_eq!(python_int_value(&json!("-3")), Some(-3));
        assert_eq!(python_int_value(&json!("not-an-id")), None);
        assert_eq!(python_int_value(&json!(null)), None);
    }

    #[test]
    fn float_conversion_accepts_python_forms() {
        assert_eq!(python_float_value(&json!(1)), Some(1.0));
        assert_eq!(python_float_value(&json!("1_0.5")), Some(10.5));
        assert_eq!(python_float_value(&json!("inf")), Some(f64::INFINITY));
        assert!(python_float_value(&json!("not-a-time")).is_none());
        assert!(python_float_value(&json!(null)).is_none());
    }
}
