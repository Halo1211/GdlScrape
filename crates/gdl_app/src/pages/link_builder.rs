//! Link recipe validation adapters backed by `gdl_links`.

use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkBuilderState {
    pub site_key: String,
    pub mode_key: String,
    pub fields: [String; 3],
    pub batch: bool,
    pub batch_text: String,
    pub drafts: BTreeMap<(String, String), ([String; 3], bool, String)>,
    pub preview: String,
    pub note: String,
    pub detected_site: String,
}

pub fn site_options(indonesian: bool) -> Vec<(String, String)> {
    let mut sites: Vec<String> = gdl_links::URL_RECIPE_MODES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    sites.sort();
    sites.dedup();
    let detect = if indonesian {
        "Kenali situs dari tautan"
    } else {
        "Detect website from URL"
    };
    let mut out = vec![("".to_owned(), detect.to_owned())];
    for site in sites {
        out.push((site.clone(), site));
    }
    out
}

pub fn mode_options(site: &str, indonesian: bool) -> Vec<(String, String)> {
    let mut keys: Vec<&str> = gdl_links::url_recipe_modes(site).unwrap_or(&[]).to_vec();
    if !keys.contains(&"url") {
        keys.push("url");
    }
    keys.into_iter()
        .map(|key| {
            let (en, id) = gdl_links::url_mode_label(key).unwrap_or((key, key));
            (key.to_owned(), if indonesian { id } else { en }.to_owned())
        })
        .collect()
}

pub fn field_specs(site: &str, mode: &str, indonesian: bool) -> Vec<(String, String, String)> {
    gdl_links::url_recipe_fields(site, mode)
        .into_iter()
        .map(|(en, id, example)| {
            (
                if indonesian {
                    id.to_owned()
                } else {
                    en.to_owned()
                },
                format!(
                    "{}{}",
                    if indonesian { "Contoh: " } else { "Example: " },
                    example
                ),
                example.to_owned(),
            )
        })
        .collect()
}

pub fn help_text(site: &str, mode: &str, indonesian: bool) -> String {
    let mut text = if indonesian {
        "Untuk beberapa target, pakai satu baris per tautan. Pisahkan beberapa kolom dengan | sesuai urutan formulir. Baris salah menahan seluruh batch. Pakai Tempel tautan lengkap untuk URL yang sudah ada.".to_owned()
    } else {
        "For several targets, use one row per link. Separate multiple fields with | in the same order as the form. A wrong row blocks the whole batch. Use Paste complete links for URLs you already have.".to_owned()
    };
    if matches!(site, "instagram" | "pixiv" | "patreon" | "fanbox") {
        text.push_str(if indonesian {
            " Login mungkin diperlukan: siapkan cookies browser atau akun sebelum menjalankan antrean."
        } else {
            " Login may be needed: prepare browser cookies or an account before running the queue."
        });
    }
    if site == "bluesky" {
        text.push_str(if indonesian {
            " Bluesky menerima handle lengkap (artist.bsky.social) atau DID (did:plc:...). ID postingan adalah bagian terakhir setelah /post/."
        } else {
            " Bluesky accepts a complete handle (artist.bsky.social) or a DID (did:plc:...). The post ID is the last part after /post/."
        });
    }
    let _ = mode;
    text
}

/// Generate a recipe URL and redact sensitive text on error surfaces.
pub fn build_link(site: &str, mode: &str, target: &str) -> Result<String, String> {
    gdl_links::build_recipe_url(site, mode, target)
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))
}

/// Build a Python-compatible single or batch recipe, preserving row-numbered
/// validation errors and de-duplicating generated URLs in encounter order.
pub fn build_links(
    site: &str,
    mode: &str,
    fields: &[String],
    batch_text: &str,
    batch: bool,
    indonesian: bool,
) -> Result<Vec<String>, String> {
    let recipe_fields = gdl_links::url_recipe_fields(site, mode);
    let targets: Vec<(usize, String)> = if batch {
        batch_text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let value = line.trim();
                (!value.is_empty()).then(|| (index + 1, value.to_owned()))
            })
            .collect()
    } else {
        let target = fields
            .iter()
            .take(recipe_fields.len())
            .map(|field| field.trim())
            .collect::<Vec<_>>()
            .join(":");
        vec![(1, target)]
    };
    let error = |en: &str, id: &str| if indonesian { id } else { en }.to_owned();
    if targets.is_empty()
        || targets.iter().any(|(_, target)| {
            target.is_empty() || target.starts_with(':') || target.ends_with(':')
        })
    {
        return Err(error(
            "Fill the fields above to see the resulting link",
            "Isi kolom di atas untuk melihat hasil tautan",
        ));
    }
    if targets.len() > 200 {
        return Err(error(
            "Use at most 200 targets per batch",
            "Gunakan paling banyak 200 target per batch",
        ));
    }
    let mut links = Vec::new();
    for (index, mut target) in targets {
        let built = (|| {
            if batch && recipe_fields.len() > 1 {
                let parts: Vec<_> = target.split('|').map(str::trim).collect();
                if parts.len() != recipe_fields.len() || parts.iter().any(|part| part.is_empty()) {
                    return Err(error(
                        &format!("Use {} fields separated by |", recipe_fields.len()),
                        &format!("Gunakan {} kolom dipisahkan dengan |", recipe_fields.len()),
                    ));
                }
                target = parts.join(":");
            }
            build_link(site, mode, &target)
        })();
        let url = built.map_err(|message| {
            format!(
                "{}{}: {message}",
                if indonesian { "Baris " } else { "Line " },
                index
            )
        })?;
        if !links.contains(&url) {
            links.push(url);
        }
    }
    Ok(links)
}

pub fn sync_state(state: &mut LinkBuilderState, indonesian: bool) {
    let modes = mode_options(&state.site_key, indonesian);
    if !modes.iter().any(|(key, _)| key == &state.mode_key) {
        state.mode_key = modes
            .first()
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| "url".to_owned());
    }
    let key = (state.site_key.clone(), state.mode_key.clone());
    if let Some((fields, batch, batch_text)) = state.drafts.get(&key).cloned() {
        state.fields = fields;
        state.batch = batch;
        state.batch_text = batch_text;
    }
    let specs = field_specs(&state.site_key, &state.mode_key, indonesian);
    let field_values: Vec<String> = state.fields.to_vec();
    match build_links(
        &state.site_key,
        &state.mode_key,
        &field_values,
        &state.batch_text,
        state.batch,
        indonesian,
    ) {
        Ok(links) => {
            state.preview = links.join("\n");
            state.detected_site = detect_site(&links);
            let count = links.len();
            state.note = if indonesian {
                format!(
                    "{count} tautan unik dikenali. Pemeriksaan hanya mencocokkan bentuk URL; akses dan unduhan belum dijalankan."
                )
            } else {
                format!(
                    "{count} unique link(s) recognized. This checks the URL format; it does not check access or download anything."
                )
            };
        }
        Err(error) => {
            state.preview.clear();
            state.detected_site.clear();
            state.note = error;
        }
    }
    let _ = specs;
}

pub fn store_draft(state: &mut LinkBuilderState) {
    state.drafts.insert(
        (state.site_key.clone(), state.mode_key.clone()),
        (state.fields.clone(), state.batch, state.batch_text.clone()),
    );
}

pub fn detect_site(links: &[String]) -> String {
    let Some(link) = links.first() else {
        return String::new();
    };
    // The studio catalog is keyed by gallery-dl extractor category, not by
    // hostname: "pixiv.net" would be discarded and Configure would open the
    // default site. parse_url_meta maps hosts to the same categories the
    // rest of the app uses (pixiv, twitter, ...).
    let (service, _ident) = gdl_core::parse_url_meta(link);
    let service = match service.as_str() {
        // bsky.app is the only host whose first label differs from the
        // extractor category used by the catalog.
        "bsky" => "bluesky",
        "-" => return String::new(),
        other => other,
    };
    service.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{build_link, build_links, field_specs, mode_options, site_options};

    #[test]
    fn invalid_link_recipe_returns_error_without_panicking() {
        assert!(build_link("unknown-site", "url", "not a URL").is_err());
    }

    #[test]
    fn builds_unique_recipe_batch_and_keeps_python_row_errors() {
        let links =
            build_links("pixiv", "user", &[], "123\n123\n", true, false).expect("valid recipe");
        assert_eq!(links, ["https://www.pixiv.net/en/users/123"]);
        assert_eq!(
            build_links("pixiv", "user", &[], "bad", true, false),
            Err("Line 1: Enter a positive numeric Pixiv user ID".to_owned())
        );
    }

    #[test]
    fn site_and_mode_options_expose_recipes() {
        let sites = site_options(false);
        assert!(sites.iter().any(|(k, _)| k == "pixiv"));
        let modes = mode_options("pixiv", false);
        assert!(modes.iter().any(|(k, _)| k == "user"));
        let fields = field_specs("pixiv", "user", false);
        assert_eq!(fields.len(), 1);
    }
}
