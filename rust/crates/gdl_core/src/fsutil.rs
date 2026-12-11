use std::path::{Path, PathBuf};
pub fn safe_expand_path(text: &str) -> PathBuf {
    let trimmed = text.trim();
    let raw = if trimmed.is_empty() { "." } else { trimmed };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if raw == "~" {
        home.clone().unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.map_or_else(|| PathBuf::from(raw), |h| h.join(rest))
    } else {
        PathBuf::from(raw)
    }
}
pub fn unique_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if !path.exists() {
        return path.to_path_buf();
    }
    let mut n = 2_u64;
    loop {
        let name = format!(
            "{}.{}",
            path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            n
        );
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}
pub fn human_size(num: f64) -> String {
    let mut value = num;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 1024.0 || unit == "TB" {
            return if unit == "B" {
                format!("{:.0} B", value)
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} TB")
}
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn read_text_safely(path: impl AsRef<Path>) -> Result<String, String> {
    const MAX: usize = 50 * 1024 * 1024;
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    if raw.len() > MAX {
        return Err(format!(
            "File is too large to import as text (more than {} MB).",
            MAX / 1024 / 1024
        ));
    }
    if raw.starts_with(&[0xff, 0xfe]) {
        let words = raw[2..]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>();
        return String::from_utf16(&words).map_err(|e| e.to_string());
    }
    if raw.starts_with(&[0xfe, 0xff]) {
        let words = raw[2..]
            .chunks_exact(2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .collect::<Vec<_>>();
        return String::from_utf16(&words).map_err(|e| e.to_string());
    }
    if raw.iter().take(8192).any(|b| *b == 0) {
        return Err("File appears to be binary or uses an unsupported text encoding.".into());
    }
    Ok(String::from_utf8_lossy(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw)).into_owned())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_human_sizes() {
        assert_eq!(human_size(1.0), "1 B");
        assert_eq!(human_size(1536.0), "1.5 KB");
    }
    #[test]
    fn expands_empty_to_dot() {
        assert_eq!(safe_expand_path(""), PathBuf::from("."));
    }
    #[test]
    fn unique_nonexisting_is_unchanged() {
        let p = PathBuf::from("not-existing-gdl-core");
        assert_eq!(unique_path(&p), p);
    }
}
