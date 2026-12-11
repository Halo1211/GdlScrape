//! Reads the public version from the repository `pyproject.toml`
//! (`[project] version`) and exposes it as `GDL_PUBLIC_VERSION` for the
//! GUI title/header, instead of the workspace `CARGO_PKG_VERSION`
//! (`0.0.0`).  Fails the build when the version cannot be found rather
//! than silently shipping a placeholder.

use std::path::PathBuf;

fn public_version() -> String {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // rust/crates/gdl_app -> repository root is three levels up.
    let pyproject = manifest_dir
        .parent()
        .and_then(|crates| crates.parent())
        .and_then(|rust| rust.parent())
        .map(|root| root.join("pyproject.toml"))
        .expect("gdl_app manifest dir has a repository root");
    println!("cargo:rerun-if-changed={}", pyproject.display());
    let text =
        std::fs::read_to_string(&pyproject).expect("pyproject.toml must be readable at build time");
    parse_project_version(&text)
        .unwrap_or_else(|| panic!("no [project] version found in {}", pyproject.display()))
}

/// Minimal TOML scan: the `version = "..."` entry inside `[project]`.
/// (Avoids a build dependency just for this one field.)
fn parse_project_version(text: &str) -> Option<String> {
    let mut in_project = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') {
            in_project = line == "[project]";
            continue;
        }
        if !in_project || !line.starts_with("version") {
            continue;
        }
        let Some((_, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim();
        if !value.is_empty() && value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some(value.to_owned());
        }
    }
    None
}

fn main() {
    let version = public_version();
    println!("cargo:rustc-env=GDL_PUBLIC_VERSION={version}");
    slint_build::compile("ui/main.slint").expect("Slint UI compilation failed");
}

#[cfg(test)]
mod tests {
    use super::parse_project_version;

    #[test]
    fn reads_project_version_only() {
        let text = "[build-system]\nversion = \"9.9.9\"\n\n[project]\nname = \"x\"\nversion = \"1.2.3\"\n\n[tool.x]\nversion = \"4.5.6\"\n";
        assert_eq!(parse_project_version(text).as_deref(), Some("1.2.3"));
        assert_eq!(parse_project_version("[project]\nname = \"x\"\n"), None);
    }
}
