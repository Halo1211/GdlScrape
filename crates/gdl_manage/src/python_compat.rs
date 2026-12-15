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
                if float != 0.0 && (float.abs() >= 1e16 || float.abs() < 1e-4) {
                    python_scientific(float)
                } else if float.fract() == 0.0 {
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

fn python_scientific(value: f64) -> String {
    let rendered = format!("{value:e}");
    let Some((mantissa, exponent)) = rendered.split_once('e') else {
        return rendered;
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    format!(
        "{mantissa}e{}{magnitude:02}",
        if exponent >= 0 { "+" } else { "-" },
        magnitude = exponent.abs()
    )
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
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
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
        let digit = i128::from(unicode_decimal_digit(c)?);
        magnitude = magnitude.saturating_mul(10).saturating_add(digit);
        if magnitude > i128::from(i64::MAX) {
            magnitude = i128::from(i64::MAX) + 1;
        }
    }
    let signed = if negative { -magnitude } else { magnitude };
    Some(signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

fn unicode_decimal_digit(ch: char) -> Option<u32> {
    const STARTS: &[u32] = &[
        0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66,
        0x0ce6, 0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946,
        0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0,
        0xa9f0, 0xaa50, 0xabf0, 0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0,
        0x112f0, 0x11450, 0x114d0, 0x11650, 0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50,
        0x11da0, 0x11f50, 0x16a60, 0x16ac0, 0x16b50, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6,
    ];
    let value = ch as u32;
    STARTS
        .iter()
        .find_map(|start| (value >= *start && value < *start + 10).then(|| value - *start))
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
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.iter().enumerate().any(|(index, ch)| {
            *ch == '_'
                && !(index > 0
                    && index + 1 < chars.len()
                    && chars[index - 1].is_ascii_digit()
                    && chars[index + 1].is_ascii_digit())
        }) {
            return None;
        }
        let cleaned: String = chars.into_iter().filter(|c| *c != '_').collect();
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
        assert_eq!(python_text(&json!(1e20)), "1e+20");
        assert_eq!(python_text(&json!(0.00001)), "1e-05");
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
        assert_eq!(python_int_value(&json!("١٢")), Some(12));
        assert_eq!(python_int_value(&json!("１２")), Some(12));
        assert_eq!(python_int_value(&json!("not-an-id")), None);
        assert_eq!(python_int_value(&json!(null)), None);
    }

    #[test]
    fn float_conversion_accepts_python_forms() {
        assert_eq!(python_float_value(&json!(1)), Some(1.0));
        assert_eq!(python_float_value(&json!("1_0.5")), Some(10.5));
        for invalid in ["_1", "1__0", "1_.", "1._0"] {
            assert!(python_float_value(&json!(invalid)).is_none());
        }
        assert_eq!(python_float_value(&json!("inf")), Some(f64::INFINITY));
        assert!(python_float_value(&json!("not-a-time")).is_none());
        assert!(python_float_value(&json!(null)).is_none());
    }
}
