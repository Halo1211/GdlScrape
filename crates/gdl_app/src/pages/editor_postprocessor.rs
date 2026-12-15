//! Task-oriented postprocessor editing view-model.
//!
//! Port of `gallery_dl_app/postprocessor_editor.py`
//! (`PostprocessorEditor`, `postprocessor_actions`, `action_title`,
//! `ugoira_settings`, `postprocessor_site_scope`): keep existing actions
//! intact while editing them through task-oriented forms.
//!
//! The Slint component lives in `ui/editor_postprocessor.slint`
//! (`PostprocessorEditor` plus the `PostprocessorProps` global).
//!
//! Behaviour notes:
//! * actions are only ever resolved for display; filters and conditions
//!   from the config are never executed here;
//! * `postprocessor_site_scope` mirrors gallery-dl's
//!   `util.build_extractor_filter` (category / basecategory / `cat:sub`
//!   entries, whitelist vs negated blacklist).  The embedded extractor
//!   snapshot normalizes names to lowercase, so matching is
//!   case-insensitive here while gallery-dl compares exact strings;
//! * Qt cursor preservation after a commit is not applicable to Slint
//!   models, so the raw multi-line texts are kept as typed instead.

// Consumed by the Composer Site Config Studio host
// (`pages::composer::init_*_editor` + callback registration).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use gdl_config::{
    ConfigPathPart, config_path_value, edit_config_path, filename_example, installed_page_types,
    installed_site_catalog, postprocessor_options, resolved_postprocessor_action,
};

fn tr(indonesian: bool, english: &str, indonesian_text: &str) -> String {
    if indonesian {
        indonesian_text.to_owned()
    } else {
        english.to_owned()
    }
}

/// Python `str(value)` for JSON values.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => super::editor_config_value::python_str(other),
    }
}

/// Python `str(mapping.get(key) or fallback)`.
fn option_or(options: &Map<String, Value>, key: &str, fallback: &str) -> String {
    match options.get(key) {
        Some(value) if truthy(value) => value_text(value),
        _ => fallback.to_owned(),
    }
}

fn option_bool(options: &Map<String, Value>, key: &str) -> bool {
    options.get(key).is_some_and(truthy)
}

/// Python truthiness for JSON values.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn config_map(config: &Value) -> Map<String, Value> {
    config.as_object().cloned().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Combo-box option tables (labels mirror the Python widgets)
// ---------------------------------------------------------------------------

/// ZIP/CBZ compression combo `(key, label)`.
pub fn compression_options(indonesian: bool) -> Vec<(String, String)> {
    [
        ("zip", "Standard ZIP compression", "Kompresi ZIP biasa"),
        (
            "store",
            "Store without compression (fast)",
            "Simpan tanpa kompresi (cepat)",
        ),
        ("bzip2", "Bzip2", "Bzip2"),
        ("lzma", "LZMA", "LZMA"),
    ]
    .iter()
    .map(|(key, english, indonesian_text)| {
        ((*key).to_owned(), tr(indonesian, english, indonesian_text))
    })
    .collect()
}

/// Label for one compression key (unknown keys show themselves).
pub fn compression_label(key: &str, indonesian: bool) -> String {
    compression_options(indonesian)
        .into_iter()
        .find(|(item, _)| item == key)
        .map_or_else(|| key.to_owned(), |(_, label)| label)
}

/// Information-file event combo `(key, label)`.
pub fn event_options(indonesian: bool) -> Vec<(String, String)> {
    [
        (
            "file",
            "One information file per downloaded file",
            "Satu file informasi per file unduhan",
        ),
        (
            "post",
            "One information file per post (when the post starts)",
            "Satu file informasi per postingan (saat mulai)",
        ),
        (
            "post-after",
            "One information file after processing the post",
            "Satu file informasi setelah postingan diproses",
        ),
        (
            "finalize",
            "Write information when the download finishes",
            "Tulis informasi saat unduhan selesai",
        ),
    ]
    .iter()
    .map(|(key, english, indonesian_text)| {
        ((*key).to_owned(), tr(indonesian, english, indonesian_text))
    })
    .collect()
}

pub fn event_label(key: &str, indonesian: bool) -> String {
    event_options(indonesian)
        .into_iter()
        .find(|(item, _)| item == key)
        .map_or_else(
            || {
                tr(
                    indonesian,
                    "Custom event (preserved)",
                    "Kejadian khusus (dipertahankan)",
                )
            },
            |(_, label)| label,
        )
}

/// JSON indentation style combo `(key, label)`.
pub fn indent_style_options(indonesian: bool) -> Vec<(String, String)> {
    [
        ("spaces", "Spaces", "Spasi"),
        ("tabs", "Tabs", "Tab"),
        ("custom", "Custom (preserved)", "Khusus (dipertahankan)"),
    ]
    .iter()
    .map(|(key, english, indonesian_text)| {
        ((*key).to_owned(), tr(indonesian, english, indonesian_text))
    })
    .collect()
}

/// Information-file location combo `(key, label)`.
pub fn location_options(indonesian: bool) -> Vec<(String, String)> {
    [
        (
            "download",
            "Relative to the media download folder",
            "Di dalam folder unduhan media",
        ),
        (
            "base",
            "Relative to the download root (separate from media)",
            "Di folder utama unduhan (terpisah dari media)",
        ),
        (
            "custom",
            "Choose another root folder…",
            "Pilih folder utama lain…",
        ),
        (
            "advanced",
            "Custom path pattern (preserved)",
            "Pola path khusus (dipertahankan)",
        ),
    ]
    .iter()
    .map(|(key, english, indonesian_text)| {
        ((*key).to_owned(), tr(indonesian, english, indonesian_text))
    })
    .collect()
}

/// Ugoira output combo `(key, label)`.
pub fn animation_format_options(indonesian: bool) -> Vec<(String, String)> {
    [
        (
            "mp4",
            "MP4 video (FFmpeg required)",
            "Video MP4 (memerlukan FFmpeg)",
        ),
        (
            "webm",
            "WebM video (FFmpeg required)",
            "Video WebM (memerlukan FFmpeg)",
        ),
        (
            "gif",
            "GIF animation (FFmpeg required)",
            "Animasi GIF (memerlukan FFmpeg)",
        ),
        (
            "zip",
            "ZIP of frames (no FFmpeg conversion)",
            "ZIP frame (tanpa konversi FFmpeg)",
        ),
        (
            "custom",
            "Custom settings (preserved)",
            "Pengaturan khusus (dipertahankan)",
        ),
    ]
    .iter()
    .map(|(key, english, indonesian_text)| {
        ((*key).to_owned(), tr(indonesian, english, indonesian_text))
    })
    .collect()
}

fn postprocessor_path(site: &str) -> Vec<ConfigPathPart> {
    let mut path = vec![ConfigPathPart::Key("extractor".to_owned())];
    if !site.is_empty() {
        path.push(ConfigPathPart::Key(site.to_owned()));
    }
    path.push(ConfigPathPart::Key("postprocessors".to_owned()));
    path
}

// ---------------------------------------------------------------------------
// Reading actions
// ---------------------------------------------------------------------------

/// Read this level's actions only: gallery-dl accumulates shared and site
/// actions.  Returns the actions and whether the level was explicit.
pub fn postprocessor_actions(
    config: &Map<String, Value>,
    site: &str,
) -> Result<(Vec<Value>, bool), String> {
    let (value, explicit) = config_path_value(config, &postprocessor_path(site), Value::Null);
    if value.is_null() {
        return Ok((Vec::new(), explicit));
    }
    let actions = match value {
        Value::Array(items) => items,
        other @ (Value::Object(_) | Value::String(_)) => vec![other],
        _ => {
            return Err(
                "Actions must be objects or named presets. Open the full catalog to inspect this value."
                    .to_owned(),
            );
        }
    };
    if actions
        .iter()
        .any(|action| !(action.is_object() || action.is_string()))
    {
        return Err(
            "Actions must be objects or named presets. Open the full catalog to inspect this value."
                .to_owned(),
        );
    }
    Ok((actions, explicit))
}

/// Display title for one action (`action_title`).
pub fn action_title(action: &Map<String, Value>, indonesian: bool) -> String {
    let names: [(&str, &str, &str); 15] = [
        (
            "zip",
            "Pack downloaded files into ZIP",
            "Kemas file unduhan ke ZIP",
        ),
        (
            "json",
            "Save information as JSON",
            "Simpan informasi ke JSON",
        ),
        (
            "jsonl",
            "Collect information in data.jsonl",
            "Kumpulkan informasi di data.jsonl",
        ),
        (
            "tags",
            "Save tags in a text file",
            "Simpan tag ke file teks",
        ),
        (
            "custom",
            "Save the post text / description",
            "Simpan teks / deskripsi postingan",
        ),
        ("cbz", "Pack a chapter into CBZ", "Kemas bab ke CBZ"),
        ("rename", "Rename files", "Ganti nama file"),
        (
            "ugoira",
            "Convert animated artwork",
            "Konversi karya animasi",
        ),
        ("hash", "Calculate file hashes", "Hitung hash file"),
        ("mtime", "Set file dates", "Atur tanggal file"),
        (
            "exec",
            "Run a configured command",
            "Jalankan perintah yang dikonfigurasi",
        ),
        ("compare", "Compare files", "Bandingkan file"),
        (
            "classify",
            "Sort files by rules",
            "Kelompokkan file sesuai aturan",
        ),
        ("directory", "Change folders", "Atur folder"),
        (
            "python",
            "Run configured Python code",
            "Jalankan kode Python yang dikonfigurasi",
        ),
    ];
    let mut key = action.get("name").map(value_text).unwrap_or_default();
    if key == "metadata" {
        key = option_or(action, "mode", "json");
    } else if key == "zip" && action.get("extension").map(value_text).as_deref() == Some("cbz") {
        key = "cbz".to_owned();
    }
    match names.iter().find(|(name, _, _)| *name == key) {
        Some((_, english, indonesian_text)) => tr(indonesian, english, indonesian_text),
        None => {
            if indonesian {
                format!("Tindakan lanjutan: {key}")
            } else {
                format!("Advanced action: {key}")
            }
        }
    }
}

/// Ugoira conversion settings matching the gallery-dl CLI recipes.
pub fn ugoira_settings(output: &str) -> Value {
    let recipes: [(&str, &[&str]); 4] = [
        (
            "mp4",
            &[
                "-c:v", "libx264", "-b:v", "5M", "-pix_fmt", "yuv420p", "-an",
            ],
        ),
        (
            "webm",
            &[
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "12",
                "-b:v",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-an",
            ],
        ),
        (
            "gif",
            &[
                "-filter_complex",
                "[0:v] split [a][b];[a] palettegen [p];[b][p] paletteuse",
            ],
        ),
        ("zip", &[]),
    ];
    let args = recipes
        .iter()
        .find(|(key, _)| *key == output)
        .map(|(_, args)| *args)
        .unwrap_or(&[]);
    json!({
        "extension": output,
        "mode": if output == "zip" { "archive" } else { "concat" },
        "ffmpeg-args": args,
        "ffmpeg-twopass": false,
        "repeat-last-frame": output != "gif",
        "libx264-prevent-odd": true,
    })
}

// ---------------------------------------------------------------------------
// Site restrictions (gallery-dl build_extractor_filter)
// ---------------------------------------------------------------------------

/// One extractor view: the category, its base category and the page type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteView {
    pub category: String,
    pub basecategory: String,
    pub subcategory: String,
}

/// Candidate `(basecategory, subcategory)` views for a site, from the
/// embedded extractor snapshot.  The snapshot has no exact basecategory
/// casing, so the family names are used as-is.
pub fn site_views(site: &str) -> Vec<SiteView> {
    let catalog = installed_site_catalog();
    let mut families: Vec<String> = catalog
        .get(site)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if families.is_empty() {
        families.push(site.to_owned());
    }
    let mut views = Vec::new();
    for family in families {
        let family = if family.is_empty() {
            site.to_owned()
        } else {
            family
        };
        for page in installed_page_types(site) {
            let view = SiteView {
                category: site.to_owned(),
                basecategory: family.clone(),
                subcategory: page,
            };
            if !views.contains(&view) {
                views.push(view);
            }
        }
    }
    views
}

/// Port of gallery-dl's `util.build_extractor_filter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractorFilter {
    categories: BTreeSet<String>,
    subcategories: BTreeSet<String>,
    pairs: Vec<(String, String)>,
    negate: bool,
}

impl ExtractorFilter {
    /// Build a filter from individual entries (`categories` in the
    /// Python helper); a comma-separated string is split by the caller.
    pub fn new(values: &[String], negate: bool) -> Self {
        let mut filter = Self {
            negate,
            ..Self::default()
        };
        for item in values {
            let (category, subcategory) = match item.split_once(':') {
                Some((category, subcategory)) => (category, subcategory),
                None => (item.as_str(), ""),
            };
            let category = category.to_lowercase();
            let subcategory = subcategory.to_lowercase();
            if !category.is_empty() && category != "*" {
                if !subcategory.is_empty() && subcategory != "*" {
                    filter.pairs.push((category, subcategory));
                } else {
                    filter.categories.insert(category);
                }
            } else if !subcategory.is_empty() && subcategory != "*" {
                filter.subcategories.insert(subcategory);
            }
        }
        filter
    }

    pub fn matches(&self, view: &SiteView) -> bool {
        if self.categories.is_empty() && self.subcategories.is_empty() && self.pairs.is_empty() {
            return self.negate;
        }
        let category = view.category.to_lowercase();
        let base = view.basecategory.to_lowercase();
        let subcategory = view.subcategory.to_lowercase();
        let mut tests: Vec<bool> = Vec::new();
        if !self.categories.is_empty() {
            let category_match =
                self.categories.contains(&category) || self.categories.contains(&base);
            tests.push(if self.negate {
                !category_match
            } else {
                category_match
            });
        }
        if !self.subcategories.is_empty() {
            let sub_match = self.subcategories.contains(&subcategory);
            tests.push(if self.negate { !sub_match } else { sub_match });
        }
        if !self.pairs.is_empty() {
            let pair_match = self.pairs.iter().any(|(pair_category, pair_sub)| {
                *pair_sub == subcategory && (*pair_category == category || *pair_category == base)
            });
            tests.push(if self.negate { !pair_match } else { pair_match });
        }
        if tests.len() == 1 {
            tests[0]
        } else if self.negate {
            tests.iter().all(|test| *test)
        } else {
            tests.iter().any(|test| *test)
        }
    }
}

/// Whether saved website/page allowlists include the action
/// (`postprocessor_site_scope`).  Returns a status
/// (`all`/`some`/`excluded`/`unknown`) and the selected page types.
pub fn postprocessor_site_scope(
    config: &Map<String, Value>,
    action: &Value,
    site: &str,
) -> (String, Vec<String>) {
    let shared = config
        .get("extractor")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let website = shared.get(site).and_then(Value::as_object).cloned();
    let mut scopes = vec![shared];
    if let Some(website) = website {
        scopes.push(website);
    }
    let options = resolved_postprocessor_action(
        config,
        action,
        Some(&postprocessor_options(config, &scopes)),
    );
    let (values, negate) = match options.get("whitelist") {
        Some(whitelist) => (Some(whitelist), false),
        None => (options.get("blacklist"), true),
    };
    let items: Vec<String> = match values {
        None => return ("all".to_owned(), Vec::new()),
        Some(Value::String(text)) if text.is_empty() => {
            return ("all".to_owned(), Vec::new());
        }
        Some(Value::Array(items)) if items.is_empty() => {
            return ("all".to_owned(), Vec::new());
        }
        Some(Value::String(text)) => text.split(',').map(str::to_owned).collect(),
        Some(Value::Array(items)) => {
            let mut strings = Vec::new();
            for item in items {
                match item.as_str() {
                    Some(text) => strings.push(text.to_owned()),
                    None => return ("unknown".to_owned(), Vec::new()),
                }
            }
            strings
        }
        Some(_) => return ("unknown".to_owned(), Vec::new()),
    };
    let candidates = site_views(site);
    if candidates.is_empty() {
        return ("unknown".to_owned(), Vec::new());
    }
    let filter = ExtractorFilter::new(&items, negate);
    let selected: BTreeSet<String> = candidates
        .iter()
        .filter(|view| filter.matches(view))
        .map(|view| view.subcategory.clone())
        .collect();
    if selected.is_empty() {
        return ("excluded".to_owned(), Vec::new());
    }
    let pages: BTreeSet<&str> = candidates
        .iter()
        .map(|view| view.subcategory.as_str())
        .collect();
    let pages: Vec<String> = pages.into_iter().map(str::to_owned).collect();
    if selected.len() == pages.len() {
        ("all".to_owned(), selected.into_iter().collect())
    } else {
        ("some".to_owned(), selected.into_iter().collect())
    }
}

// ---------------------------------------------------------------------------
// Editor changes and state
// ---------------------------------------------------------------------------

/// Side effect the host composer must apply (`stage_postprocessors` /
/// `stage_postprocessor_setting` in Python).
#[derive(Clone, Debug, PartialEq)]
pub enum PostprocessorChange {
    /// Save (or clear, when empty) this target's action list.
    Actions { site: String, actions: Vec<Value> },
    /// Remove the target's overrides so shared actions apply again.
    RemoveActions { site: String },
    /// Stage one extractor setting (`ugoira` source mode).
    Setting {
        site: String,
        key: String,
        value: Value,
    },
    /// Open the full catalog at this row (`advancedRequested`).
    Advanced {
        site: String,
        name: String,
        row: i32,
    },
}

/// Apply a change to a config document (used by the host and by tests).
pub fn apply_change(config: &mut Value, change: &PostprocessorChange) {
    let Some(root) = config.as_object() else {
        return;
    };
    let updated = match change {
        PostprocessorChange::Actions { site, actions } => edit_config_path(
            root,
            &postprocessor_path(site),
            Some(&Value::Array(actions.clone())),
            false,
        ),
        PostprocessorChange::RemoveActions { site } => {
            edit_config_path(root, &postprocessor_path(site), None, true)
        }
        PostprocessorChange::Setting { site, key, value } => {
            let mut path = vec![ConfigPathPart::Key("extractor".to_owned())];
            if !site.is_empty() {
                path.push(ConfigPathPart::Key(site.clone()));
            }
            path.push(ConfigPathPart::Key(key.clone()));
            edit_config_path(root, &path, Some(value), false)
        }
        PostprocessorChange::Advanced { .. } => return,
    };
    if let Ok(updated) = updated
        && let Some(root) = config.as_object_mut()
    {
        *root = updated;
    }
}

/// Selected action form state plus the lists and previews around it.
#[derive(Clone, Debug)]
pub struct PostprocessorState {
    pub indonesian: bool,
    pub sites: Vec<String>,
    pub config: Value,
    pub site: String,
    pub actions: Vec<Value>,
    pub explicit: bool,
    pub valid: bool,
    pub selected: i32,
    pub task: String,

    pub source_text: String,
    pub shared_text: String,
    pub shared_visible: bool,
    pub task_help: String,
    pub action_titles: Vec<String>,
    pub result_text: String,
    pub name_preview: String,

    pub up_enabled: bool,
    pub down_enabled: bool,
    pub remove_enabled: bool,

    pub zip_visible: bool,
    pub zip_keep: bool,
    pub zip_compression: String,
    pub zip_compression_choices: Vec<String>,
    pub zip_files_text: String,
    pub zip_files_enabled: bool,

    pub metadata_visible: bool,
    pub json_visible: bool,
    pub custom_visible: bool,
    pub event: String,
    pub event_choices: Vec<String>,
    pub filename: String,
    pub filename_placeholder: String,
    pub indent_style: String,
    pub indent: i32,
    pub indent_enabled: bool,
    pub ascii: bool,
    pub content: String,
    pub directory: String,
    pub directory_read_only: bool,
    pub location: String,
    pub location_choices: Vec<String>,
    pub location_note: String,

    pub animation_visible: bool,
    pub animation_format: String,
    pub animation_keep: bool,

    pub date_visible: bool,
    pub date_value: String,
}

impl PostprocessorState {
    pub fn new(sites: Vec<String>, config: Value, site: &str, indonesian: bool) -> Self {
        let mut state = Self {
            indonesian,
            sites,
            config,
            site: site.to_owned(),
            actions: Vec::new(),
            explicit: false,
            valid: true,
            selected: -1,
            task: "zip".to_owned(),
            source_text: String::new(),
            shared_text: String::new(),
            shared_visible: false,
            task_help: String::new(),
            action_titles: Vec::new(),
            result_text: String::new(),
            name_preview: String::new(),
            up_enabled: false,
            down_enabled: false,
            remove_enabled: false,
            zip_visible: false,
            zip_keep: false,
            zip_compression: "store".to_owned(),
            zip_compression_choices: Vec::new(),
            zip_files_text: String::new(),
            zip_files_enabled: true,
            metadata_visible: false,
            json_visible: false,
            custom_visible: false,
            event: "file".to_owned(),
            event_choices: Vec::new(),
            filename: String::new(),
            filename_placeholder: String::new(),
            indent_style: "spaces".to_owned(),
            indent: 4,
            indent_enabled: true,
            ascii: false,
            content: String::new(),
            directory: String::new(),
            directory_read_only: false,
            location: "download".to_owned(),
            location_choices: Vec::new(),
            location_note: String::new(),
            animation_visible: false,
            animation_format: "custom".to_owned(),
            animation_keep: false,
            date_visible: false,
            date_value: String::new(),
        };
        state.reload(0);
        state.explain_task();
        state
    }

    fn site_label(&self) -> String {
        if self.site.is_empty() {
            tr(self.indonesian, "All websites", "Semua situs")
        } else {
            self.site.clone()
        }
    }

    /// Site combo entries: all websites plus the catalog.
    pub fn site_options(&self) -> Vec<String> {
        let mut options = vec![tr(self.indonesian, "All websites", "Semua situs")];
        options.extend(self.sites.iter().cloned());
        options
    }

    pub fn site_index(&self) -> i32 {
        if self.site.is_empty() {
            0
        } else {
            self.sites
                .iter()
                .position(|site| site == &self.site)
                .map_or(0, |index| index as i32 + 1)
        }
    }

    pub fn select_site(&mut self, index: usize) -> Vec<PostprocessorChange> {
        self.site = if index == 0 {
            String::new()
        } else {
            self.sites.get(index - 1).cloned().unwrap_or_default()
        };
        self.reload(0);
        Vec::new()
    }

    fn resolved(&self, row: i32) -> Map<String, Value> {
        if row < 0 {
            return Map::new();
        }
        let config = config_map(&self.config);
        self.actions
            .get(row as usize)
            .map(|action| resolved_postprocessor_action(&config, action, None))
            .unwrap_or_default()
    }

    /// Task combo entries (labels, keys): the fixed tasks plus saved presets.
    pub fn task_options(&self) -> Vec<(String, String)> {
        let mut options = Vec::new();
        for key in [
            "zip", "json", "tags", "jsonl", "custom", "cbz", "ugoira", "mtime",
        ] {
            let action = if key == "ugoira" || key == "mtime" {
                json!({"name": key})
            } else if key == "zip" || key == "cbz" {
                json!({"name": "zip", "extension": key})
            } else {
                json!({"name": "metadata", "mode": key})
            };
            let title = action_title(
                &action.as_object().cloned().unwrap_or_default(),
                self.indonesian,
            );
            options.push((title, key.to_owned()));
        }
        options.push((
            tr(
                self.indonesian,
                "CBZ + information inside (keep originals)",
                "CBZ + informasi di dalam (file asli tetap ada)",
            ),
            "cbz-info".to_owned(),
        ));
        if let Some(presets) = self.config.get("postprocessor").and_then(Value::as_object) {
            for (name, value) in presets {
                if value.is_object()
                    && !name.starts_with('#')
                    && !options
                        .iter()
                        .any(|(_, key)| key == &format!("preset:{name}"))
                {
                    options.push((
                        tr(
                            self.indonesian,
                            "Use saved action: ",
                            "Pakai tindakan tersimpan: ",
                        ) + name,
                        format!("preset:{name}"),
                    ));
                }
            }
        }
        options
    }

    pub fn task_index(&self) -> i32 {
        self.task_options()
            .iter()
            .position(|(_, key)| key == &self.task)
            .map_or(0, |index| index as i32)
    }

    /// Explanation under the task combo (`explain_task`).
    pub fn explain_task(&mut self) {
        let texts: [(&str, &str, &str); 9] = [
            (
                "cbz-info",
                "Creates info.json when the gallery starts, then packs it with the downloaded images into CBZ. Sets up two ordered actions and keeps original files.",
                "Membuat info.json saat galeri dimulai, lalu mengemasnya bersama gambar unduhan ke CBZ. Menyiapkan dua tindakan berurutan dan mempertahankan file asli.",
            ),
            (
                "zip",
                "Example: a folder of photos becomes a ZIP beside that folder. Original files are kept by default. JSON/tag sidecar files are separate from the ZIP.",
                "Contoh: folder foto dikemas ke ZIP di samping folder itu. File asli dipertahankan secara bawaan. File informasi JSON/tag terpisah dari ZIP.",
            ),
            (
                "json",
                "Each downloaded file gets an information file. Example: photo.jpg → photo.jpg.json, with the metadata returned by the website.",
                "Setiap file unduhan mendapat file informasi. Contoh: photo.jpg → photo.jpg.json, berisi metadata yang diberikan situs.",
            ),
            (
                "tags",
                "Save available tags as one tag per line. Example: photo.jpg → photo.jpg.txt. The website must supply tag metadata.",
                "Simpan tag yang tersedia, satu tag per baris. Contoh: photo.jpg → photo.jpg.txt. Situs perlu menyediakan metadata tag.",
            ),
            (
                "jsonl",
                "Append information for downloaded files into data.jsonl. Each line is one JSON record; existing records are retained.",
                "Tambahkan informasi file unduhan ke data.jsonl. Satu baris berisi satu catatan JSON; catatan lama tetap ada.",
            ),
            (
                "custom",
                "Write the post text or description to {id}.txt once per post. Change the text pattern below for website-specific content.",
                "Tulis teks atau deskripsi ke {id}.txt satu kali per postingan. Ubah pola teks di bawah untuk konten khusus situs.",
            ),
            (
                "cbz",
                "Create a comic-reader archive beside the chapter folder. Original files are kept by default.",
                "Buat arsip pembaca komik di samping folder bab. File asli dipertahankan secara bawaan.",
            ),
            (
                "ugoira",
                "Convert Pixiv/Danbooru Ugoira to MP4, WebM, GIF or a frame ZIP. MP4 is initially selected and source files are kept. FFmpeg is needed for video/GIF output.",
                "Konversi Ugoira Pixiv/Danbooru ke MP4, WebM, GIF atau ZIP frame. Awalnya memakai MP4 dan file sumber dipertahankan. FFmpeg diperlukan untuk video/GIF.",
            ),
            (
                "mtime",
                "Set the modification date from {date} metadata. Choose a website first if its date field differs.",
                "Atur tanggal modifikasi memakai metadata {date}. Pilih situs terlebih dahulu jika field tanggalnya berbeda.",
            ),
        ];
        let key = self.task.clone();
        self.task_help = if key.starts_with("preset:") {
            tr(
                self.indonesian,
                "References a named action from your config. Editing the added action here changes only this target, keeping the saved definition intact.",
                "Memakai tindakan bernama dari config Anda. Mengedit tindakan yang ditambahkan hanya mengubah target ini; definisi tersimpannya tetap utuh.",
            )
        } else {
            let detail = texts
                .iter()
                .find(|(name, _, _)| *name == key)
                .map(|(_, english, indonesian_text)| tr(self.indonesian, english, indonesian_text))
                .unwrap_or_default();
            tr(
                self.indonesian,
                "When added with default settings: ",
                "Saat ditambahkan dengan pengaturan awal: ",
            ) + &detail
        };
    }

    /// Rebuild the list and previews for the selected site (`reload`).
    pub fn reload(&mut self, selected: i32) {
        let config = config_map(&self.config);
        match postprocessor_actions(&config, &self.site) {
            Ok((actions, explicit)) => {
                self.actions = actions;
                self.explicit = explicit;
                self.valid = true;
            }
            Err(error) => {
                self.actions.clear();
                self.valid = false;
                // Reset the selection first: a stale row kept up/remove
                // enabled and highlighted a row that no longer exists.
                self.selected = -1;
                self.action_titles.clear();
                self.source_text = error;
                self.select_action();
                return;
            }
        }
        self.action_titles = self
            .actions
            .iter()
            .map(|action| {
                let resolved = resolved_postprocessor_action(&config, action, None);
                let mut title = action_title(&resolved, self.indonesian);
                if let Value::String(name) = action {
                    title.push_str(&tr(self.indonesian, " · saved: ", " · tersimpan: "));
                    title.push_str(name);
                }
                title
            })
            .collect();
        let target = self.site_label();
        self.source_text = tr(
            self.indonesian,
            &format!(
                "{target}: {} action(s) saved at this level.{}",
                self.actions.len(),
                if self.explicit {
                    ""
                } else {
                    " No local list yet."
                }
            ),
            &format!(
                "{target}: {} tindakan tersimpan pada tingkat ini.{}",
                self.actions.len(),
                if self.explicit {
                    ""
                } else {
                    " Belum ada daftar khusus."
                }
            ),
        );
        let shared = if self.site.is_empty() {
            Vec::new()
        } else {
            postprocessor_actions(&config, "").map_or_else(|_| Vec::new(), |(actions, _)| actions)
        };
        self.shared_visible = !shared.is_empty();
        if self.shared_visible {
            let mut lines = vec![tr(
                self.indonesian,
                "Shared actions for this website:",
                "Tindakan bersama untuk situs ini:",
            )];
            for action in &shared {
                let resolved = resolved_postprocessor_action(&config, action, None);
                let title = action_title(&resolved, self.indonesian);
                let (status, pages) = postprocessor_site_scope(&config, action, &self.site);
                let mut label = if status == "all" {
                    tr(
                        self.indonesian,
                        "Allowed on this website",
                        "Diizinkan pada situs ini",
                    )
                } else if status == "excluded" {
                    tr(
                        self.indonesian,
                        "Excluded by saved website restrictions",
                        "Dikecualikan oleh batasan situs tersimpan",
                    )
                } else if status == "some" {
                    tr(
                        self.indonesian,
                        "Only on page types: ",
                        "Hanya pada jenis halaman: ",
                    ) + &pages.join(", ")
                } else {
                    tr(
                        self.indonesian,
                        "Advanced restrictions preserved",
                        "Batasan lanjutan dipertahankan",
                    )
                };
                if status != "excluded" && resolved.contains_key("filter") {
                    label.push_str(&tr(
                        self.indonesian,
                        "; also depends on its saved condition",
                        "; juga mengikuti kondisi tersimpan",
                    ));
                }
                lines.push(format!("• {title} — {label}"));
            }
            lines.push(tr(
                self.indonesian,
                "Site actions add to shared actions. Saved conditions, page-specific options and postprocess switches still apply. Edit shared actions by choosing All websites.",
                "Tindakan situs menambah tindakan bersama. Kondisi, opsi khusus halaman dan sakelar postprocess tetap berlaku. Edit tindakan bersama dengan memilih Semua situs.",
            ));
            self.shared_text = lines.join("\n");
        } else {
            self.shared_text.clear();
        }
        let last = self.actions.len() as i32 - 1;
        self.selected = if self.actions.is_empty() {
            -1
        } else {
            selected.min(last)
        };
        self.select_action();
    }

    /// Load the selected action into the form (`select_action`).
    pub fn select_action(&mut self) {
        let row = self.selected;
        self.up_enabled = row > 0;
        self.down_enabled = row >= 0 && row < self.actions.len() as i32 - 1;
        self.remove_enabled = row >= 0;
        let action = self.resolved(row);
        let name = action.get("name").map(value_text).unwrap_or_default();
        self.zip_visible = name == "zip";
        self.animation_visible = name == "ugoira";
        self.date_visible = name == "mtime";
        let mode = option_or(&action, "mode", "json");
        self.metadata_visible =
            name == "metadata" && ["json", "jsonl", "tags", "custom"].contains(&mode.as_str());
        self.json_visible = mode == "json" || mode == "jsonl";
        self.custom_visible = mode == "custom";

        self.zip_keep = option_bool(&action, "keep-files");
        let compression = option_or(&action, "compression", "store");
        self.zip_compression = compression.clone();
        self.zip_compression_choices = ["zip", "store", "bzip2", "lzma"]
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        if !self.zip_compression_choices.contains(&compression) {
            self.zip_compression_choices.push(compression);
        }
        let files = action.get("files").cloned().unwrap_or(json!([]));
        let simple_files =
            matches!(&files, Value::Array(items) if items.iter().all(Value::is_string));
        self.zip_files_enabled = simple_files;
        self.zip_files_text = if simple_files {
            files
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        } else {
            tr(
                self.indonesian,
                "Advanced value preserved; edit through More options.",
                "Nilai lanjutan dipertahankan; edit melalui Opsi lain.",
            )
        };

        let mut animation_type = "custom".to_owned();
        let action_mode = action.get("mode").map(value_text);
        if action_mode.as_deref() == Some("archive") {
            animation_type = if option_or(&action, "extension", "zip") == "zip" {
                "zip".to_owned()
            } else {
                "custom".to_owned()
            };
        } else if matches!(
            action_mode.as_deref().unwrap_or("concat"),
            "concat" | "auto"
        ) {
            for key in ["mp4", "webm", "gif"] {
                let expected = ugoira_settings(key);
                if action.get("extension").map(value_text).as_deref() == Some(key)
                    && action.get("ffmpeg-args").cloned().unwrap_or(json!([]))
                        == expected.get("ffmpeg-args").cloned().unwrap_or(json!([]))
                {
                    animation_type = key.to_owned();
                    break;
                }
            }
        }
        self.animation_format = animation_type;
        self.animation_keep = option_bool(&action, "keep-files");

        self.date_value = action.get("value").map(value_text).unwrap_or_default();

        let event = option_or(&action, "event", "file");
        self.event_choices = ["file", "post", "post-after", "finalize"]
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        if !self.event_choices.contains(&event) {
            self.event_choices.push(event.clone());
        }
        self.event = event;

        self.filename = action.get("filename").map(value_text).unwrap_or_default();
        let indent = action.get("indent").cloned().unwrap_or(json!(4));
        self.indent_style = match &indent {
            Value::String(text) if text == "\t" => "tabs".to_owned(),
            Value::Number(number) if number.is_i64() || number.is_u64() => "spaces".to_owned(),
            _ => "custom".to_owned(),
        };
        self.indent = match &indent {
            Value::Number(number) if number.is_i64() || number.is_u64() => {
                number.as_i64().unwrap_or(4) as i32
            }
            _ => 4,
        };
        self.indent_enabled = self.indent_style == "spaces";

        let base = action
            .get("base-directory")
            .cloned()
            .unwrap_or(json!(false));
        self.location = match &base {
            Value::Bool(false) | Value::Null => "download".to_owned(),
            Value::Bool(true) => "base".to_owned(),
            Value::String(_) => "custom".to_owned(),
            _ => "advanced".to_owned(),
        };
        self.location_choices = ["download", "base", "custom", "advanced"]
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        let directory = action.get("directory").cloned().unwrap_or(json!("."));
        let simple_directory = match &directory {
            Value::String(_) => true,
            Value::Array(items) => items.iter().all(Value::is_string),
            _ => false,
        };
        self.directory_read_only = !simple_directory;
        self.directory = match &directory {
            Value::Array(items) if simple_directory => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
            Value::String(text) => text.clone(),
            other => value_text(other),
        };
        let anchor = if self.location == "download" {
            tr(
                self.indonesian,
                "Media download folder",
                "Folder unduhan media",
            )
        } else if self.location == "base" {
            tr(self.indonesian, "Download root", "Folder utama unduhan")
        } else {
            value_text(&base)
        };
        let suffix = match &directory {
            Value::Array(items) if simple_directory => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" / "),
            other => value_text(other),
        };
        self.location_note = tr(
            self.indonesian,
            &format!(
                "Location: {anchor}{suffix_note}. Metadata patterns use this website's fields. A custom root/pattern from config is preserved until changed.",
                suffix_note = if !suffix.is_empty() && suffix != "." {
                    format!(" / {suffix}")
                } else {
                    String::new()
                }
            ),
            &format!(
                "Lokasi: {anchor}{suffix_note}. Pola metadata memakai field situs ini. Lokasi/pola khusus dari config tetap utuh sampai diubah.",
                suffix_note = if !suffix.is_empty() && suffix != "." {
                    format!(" / {suffix}")
                } else {
                    String::new()
                }
            ),
        );

        self.ascii = option_bool(&action, "ascii");
        self.content = match action.get("format") {
            Some(value) => value_text(value),
            None => match action.get("content-format") {
                Some(value) => value_text(value),
                None => "{content|description}\n".to_owned(),
            },
        };
        self.filename_placeholder = if mode == "jsonl" {
            tr(
                self.indonesian,
                "Blank: use data.jsonl",
                "Kosong: pakai data.jsonl",
            )
        } else {
            tr(
                self.indonesian,
                "Blank: use the downloaded file name + .json/.txt",
                "Kosong: pakai nama file unduhan + .json/.txt",
            )
        };

        if !self.filename.is_empty() {
            let example_site = if self.site.is_empty() {
                "website"
            } else {
                self.site.as_str()
            };
            self.name_preview = match filename_example(&self.filename, example_site) {
                Ok(example) => {
                    tr(
                        self.indonesian,
                        "Example with sample data: ",
                        "Contoh dengan data ilustrasi: ",
                    ) + &example
                }
                Err(_) => tr(
                    self.indonesian,
                    "Advanced pattern preserved; actual names depend on website metadata.",
                    "Pola lanjutan dipertahankan; nama sebenarnya mengikuti metadata situs.",
                ),
            };
        } else if mode == "jsonl" {
            self.name_preview = tr(
                self.indonesian,
                "Uses data.jsonl in the selected information folder.",
                "Memakai data.jsonl di folder informasi terpilih.",
            );
        } else {
            self.name_preview = tr(
                self.indonesian,
                "Uses the downloaded file name. Patterns use the metadata supplied by each website.",
                "Memakai nama file unduhan. Pola menggunakan metadata yang diberikan masing-masing situs.",
            );
        }

        self.result_text = self.result_for(&action);
    }

    fn result_for(&self, action: &Map<String, Value>) -> String {
        let name = action.get("name").map(value_text).unwrap_or_default();
        let mut text = if name == "zip" {
            let mut text = if self.zip_keep {
                tr(
                    self.indonesian,
                    "Result: ZIP and original files.",
                    "Hasil: ZIP dan file asli.",
                )
            } else {
                tr(
                    self.indonesian,
                    "Result: ZIP. Original downloaded files are removed after being added to it.",
                    "Hasil: ZIP. File unduhan asli dihapus setelah dimasukkan ke ZIP.",
                )
            };
            if action.get("extension").map(value_text).as_deref() == Some("cbz") {
                text = text.replace("ZIP", "CBZ");
            }
            if action.get("files").is_some_and(truthy) {
                text.push_str(&tr(
                    self.indonesian,
                    " Includes the extra files listed above if they exist.",
                    " Menyertakan file tambahan di atas jika tersedia.",
                ));
            }
            text
        } else if name == "metadata" {
            let mut text = tr(
                self.indonesian,
                "Result: an extra information/tag file. Downloaded files remain unchanged.",
                "Hasil: file informasi/tag tambahan. File unduhan tetap seperti semula.",
            );
            if action.get("filename").is_some_and(truthy)
                || action.get("directory").is_some_and(truthy)
            {
                text.push_str(&tr(
                    self.indonesian,
                    " Uses a custom filename/folder from your config.",
                    " Memakai nama file/folder khusus dari config Anda.",
                ));
            }
            text
        } else if name == "ugoira" {
            let output = option_or(action, "extension", "webm").to_uppercase();
            let mut text = if self.indonesian {
                format!("Hasil: animasi {output}. ")
            } else {
                format!("Result: {output} animation. ")
            };
            text.push_str(&if self.animation_keep {
                tr(
                    self.indonesian,
                    "Original animation files are kept.",
                    "File animasi asli dipertahankan.",
                )
            } else {
                tr(
                    self.indonesian,
                    "Source animation files are removed after successful conversion.",
                    "File animasi sumber dihapus setelah konversi berhasil.",
                )
            });
            if action.get("mode").map(value_text).as_deref() != Some("archive") {
                text.push_str(&tr(
                    self.indonesian,
                    " Requires the configured conversion tool (usually FFmpeg).",
                    " Memerlukan alat konversi yang dikonfigurasi (biasanya FFmpeg).",
                ));
            }
            text
        } else if name == "mtime" {
            tr(
                self.indonesian,
                "Result: the file modification date follows website metadata.",
                "Hasil: tanggal modifikasi file mengikuti metadata situs.",
            )
        } else {
            tr(
                self.indonesian,
                "Select or add an action. Existing advanced actions can be edited through More options.",
                "Pilih atau tambahkan tindakan. Tindakan lanjutan yang sudah ada bisa diedit melalui Opsi lain.",
            )
        };
        if ["filter", "whitelist", "blacklist"]
            .iter()
            .any(|key| action.contains_key(*key))
        {
            text.push_str(&tr(
                self.indonesian,
                " Saved conditions/site restrictions apply to this action.",
                " Kondisi/batasan situs yang tersimpan berlaku untuk tindakan ini.",
            ));
        }
        text + &tr(
            self.indonesian,
            " Save config to use these actions on future downloads.",
            " Simpan config agar tindakan dipakai pada unduhan berikutnya.",
        )
    }

    fn editable_action(&mut self, row: usize) -> Option<&mut Map<String, Value>> {
        if let Some(Value::String(name)) = self.actions.get(row) {
            let name = name.clone();
            self.actions[row] = json!({ "type": name });
        }
        self.actions.get_mut(row).and_then(Value::as_object_mut)
    }

    /// Publish the current list and reload (`commit`).
    pub fn commit(&mut self, selected: i32) -> PostprocessorChange {
        let change = PostprocessorChange::Actions {
            site: self.site.clone(),
            actions: self.actions.clone(),
        };
        apply_change(&mut self.config, &change);
        self.reload(selected);
        change
    }

    /// Add the selected task (`add_action`).
    pub fn add_action(&mut self) -> Vec<PostprocessorChange> {
        if !self.valid {
            return Vec::new();
        }
        let key = self.task.clone();
        let mut changes = Vec::new();
        if key == "cbz-info" {
            self.actions.extend([
                json!({"name": "metadata", "mode": "json", "event": "init", "filename": "info.json", "indent": 2, "ascii": false}),
                json!({"name": "zip", "extension": "cbz", "compression": "store", "keep-files": true, "files": ["info.json"]}),
            ]);
            let selected = self.actions.len() as i32 - 1;
            changes.push(self.commit(selected));
            return changes;
        }
        let action = if let Some(preset) = key.strip_prefix("preset:") {
            Value::String(preset.to_owned())
        } else if key == "zip" || key == "cbz" {
            let mut action = json!({"name": "zip", "compression": "zip", "keep-files": true});
            if key == "cbz" {
                action["extension"] = json!("cbz");
            }
            action
        } else if key == "custom" {
            json!({"name": "metadata", "mode": "custom", "event": "post", "filename": "{id}.txt", "format": "{content|description}\n"})
        } else if key == "ugoira" {
            if !["", "pixiv", "danbooru"].contains(&self.site.as_str()) {
                self.task_help = tr(
                    self.indonesian,
                    "Choose Pixiv, Danbooru or All websites for this action.",
                    "Pilih Pixiv, Danbooru atau Semua situs untuk tindakan ini.",
                );
                return Vec::new();
            }
            let mut action = ugoira_settings("mp4");
            if let Some(map) = action.as_object_mut() {
                map.insert("name".to_owned(), json!("ugoira"));
                map.insert("keep-files".to_owned(), json!(true));
                map.insert("whitelist".to_owned(), json!(["pixiv", "danbooru"]));
            }
            changes.push(PostprocessorChange::Setting {
                site: self.site.clone(),
                key: "ugoira".to_owned(),
                value: json!("original"),
            });
            if self.site.is_empty() {
                let config = config_map(&self.config);
                for target in ["pixiv", "danbooru"] {
                    let path = vec![
                        ConfigPathPart::Key("extractor".to_owned()),
                        ConfigPathPart::Key(target.to_owned()),
                        ConfigPathPart::Key("ugoira".to_owned()),
                    ];
                    let (mode, explicit) = config_path_value(&config, &path, Value::Null);
                    if explicit && mode != json!("original") {
                        changes.push(PostprocessorChange::Setting {
                            site: target.to_owned(),
                            key: "ugoira".to_owned(),
                            value: json!("original"),
                        });
                    }
                }
            }
            action
        } else if key == "mtime" {
            json!({"name": "mtime", "value": "{date}"})
        } else {
            json!({"name": "metadata", "mode": key, "event": "file"})
        };
        let mut action = action;
        if (key == "json" || key == "jsonl")
            && let Some(map) = action.as_object_mut()
        {
            map.insert("indent".to_owned(), json!(2));
            map.insert("ascii".to_owned(), json!(false));
        }
        self.actions.push(action);
        let selected = self.actions.len() as i32 - 1;
        changes.push(self.commit(selected));
        changes
    }

    /// Edit ZIP settings (`edit_zip`); returns the change when applied.
    pub fn edit_zip(&mut self, key: &str) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row < 0 || self.resolved(row).get("name").map(value_text).as_deref() != Some("zip") {
            return None;
        }
        let raw_files = self.zip_files_text.clone();
        let keep = self.zip_keep;
        let compression = self.zip_compression.clone();
        let action = self.editable_action(row as usize)?;
        match key {
            "files" => {
                let files: Vec<Value> = raw_files
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .fold(Vec::new(), |mut items: Vec<Value>, line| {
                        if !items.iter().any(|item| item.as_str() == Some(line)) {
                            items.push(json!(line));
                        }
                        items
                    });
                action.insert("files".to_owned(), Value::Array(files));
            }
            "keep-files" => {
                action.insert("keep-files".to_owned(), json!(keep));
            }
            _ => {
                action.insert("compression".to_owned(), json!(compression));
            }
        }
        let change = self.commit(row);
        if key == "files" {
            self.zip_files_text = raw_files;
        }
        Some(change)
    }

    /// Edit information-file settings (`edit_metadata`).
    pub fn edit_metadata(&mut self, key: &str) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row < 0 || self.resolved(row).get("name").map(value_text).as_deref() != Some("metadata")
        {
            return None;
        }
        if key == "indent-style" && self.indent_style == "custom" {
            self.select_action();
            return None;
        }
        let raw_directory = self.directory.clone();
        let resolved = self.resolved(row);
        let content_field =
            if resolved.contains_key("format") || !resolved.contains_key("content-format") {
                "format"
            } else {
                "content-format"
            };
        let event = self.event.clone();
        let filename = self.filename.clone();
        let indent = self.indent;
        let ascii = self.ascii;
        let style = self.indent_style.clone();
        let content = self.content.clone();
        let directory = self.directory.clone();
        let action = self.editable_action(row as usize)?;
        match key {
            "directory" => {
                let lines: Vec<Value> = directory.lines().map(|line| json!(line)).collect();
                action.insert("directory".to_owned(), Value::Array(lines));
            }
            "indent-style" => {
                action.insert(
                    "indent".to_owned(),
                    if style == "tabs" {
                        json!("\t")
                    } else {
                        json!(indent)
                    },
                );
            }
            "content" => {
                action.insert(content_field.to_owned(), json!(content));
            }
            "filename" if filename.is_empty() => {
                if action.contains_key("type") {
                    action.insert("filename".to_owned(), Value::Null);
                } else {
                    action.remove("filename");
                }
            }
            "event" => {
                action.insert("event".to_owned(), json!(event));
            }
            "filename" => {
                action.insert("filename".to_owned(), json!(filename));
            }
            "indent" => {
                action.insert("indent".to_owned(), json!(indent));
            }
            "ascii" => {
                action.insert("ascii".to_owned(), json!(ascii));
            }
            _ => return None,
        }
        let change = self.commit(row);
        if key == "directory" {
            self.directory = raw_directory;
        }
        Some(change)
    }

    /// Edit animation settings (`edit_animation`).
    pub fn edit_animation(&mut self, key: &str) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row < 0 || self.resolved(row).get("name").map(value_text).as_deref() != Some("ugoira") {
            return None;
        }
        if key == "format" && self.animation_format == "custom" {
            return None;
        }
        let format = self.animation_format.clone();
        let keep = self.animation_keep;
        let action = self.editable_action(row as usize)?;
        if key == "keep-files" {
            action.insert("keep-files".to_owned(), json!(keep));
        } else if let Some(settings) = ugoira_settings(&format).as_object() {
            for (setting, value) in settings {
                action.insert(setting.clone(), value.clone());
            }
        }
        Some(self.commit(row))
    }

    /// Edit the mtime date field (`edit_date`).
    pub fn edit_date(&mut self, value: &str) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row < 0 || self.resolved(row).get("name").map(value_text).as_deref() != Some("mtime") {
            return None;
        }
        let action = self.editable_action(row as usize)?;
        action.insert("value".to_owned(), json!(value));
        Some(self.commit(row))
    }

    /// Location combo changed (`change_metadata_location`); `custom`
    /// is a request for the folder picker, handled by
    /// [`Self::choose_metadata_root`].
    pub fn change_metadata_location(&mut self) -> Option<PostprocessorChange> {
        if self.selected < 0 {
            return None;
        }
        match self.location.as_str() {
            "custom" => None,
            "download" | "base" => {
                let is_base = self.location == "base";
                let action = self.editable_action(self.selected as usize)?;
                action.insert("base-directory".to_owned(), json!(is_base));
                Some(self.commit(self.selected))
            }
            _ => {
                self.select_action();
                None
            }
        }
    }

    /// Folder picker result (`choose_metadata_root`); an empty choice
    /// cancels and reloads the form.
    pub fn choose_metadata_root(&mut self, chosen: Option<&str>) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row < 0 || self.resolved(row).get("name").map(value_text).as_deref() != Some("metadata")
        {
            return None;
        }
        match chosen.filter(|path| !path.is_empty()) {
            Some(path) => {
                let action = self.editable_action(row as usize)?;
                action.insert("base-directory".to_owned(), json!(path));
                Some(self.commit(row))
            }
            None => {
                self.select_action();
                None
            }
        }
    }

    /// Suggested information-file name (`use_title_filename`).
    pub fn use_title_filename(&mut self) {
        let mode = if self.selected >= 0 {
            option_or(&self.resolved(self.selected), "mode", "json")
        } else {
            "json".to_owned()
        };
        let extension = if mode == "tags" || mode == "custom" {
            "txt"
        } else if mode == "jsonl" {
            "jsonl"
        } else {
            "json"
        };
        self.filename = format!("{{title}} [{{id}}].{extension}");
        self.filename_placeholder = if mode == "jsonl" {
            tr(
                self.indonesian,
                "Blank: use data.jsonl",
                "Kosong: pakai data.jsonl",
            )
        } else {
            tr(
                self.indonesian,
                "Blank: use the downloaded file name + .json/.txt",
                "Kosong: pakai nama file unduhan + .json/.txt",
            )
        };
    }

    /// Reorder the selected action (`move`).
    pub fn move_action(&mut self, offset: i32) -> Option<PostprocessorChange> {
        let row = self.selected;
        let other = row + offset;
        if row >= 0 && other >= 0 && (other as usize) < self.actions.len() {
            self.actions.swap(row as usize, other as usize);
            return Some(self.commit(other));
        }
        None
    }

    /// Remove the selected action (`remove_action`).
    pub fn remove_action(&mut self) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row >= 0 && (row as usize) < self.actions.len() {
            self.actions.remove(row as usize);
            return Some(self.commit((row - 1).max(0)));
        }
        None
    }

    /// Drop the target's overrides (`use_default`).
    pub fn use_default(&mut self) -> PostprocessorChange {
        let change = PostprocessorChange::RemoveActions {
            site: self.site.clone(),
        };
        apply_change(&mut self.config, &change);
        self.reload(0);
        change
    }

    /// Signal the host to open the full catalog (`open_advanced`).
    pub fn open_advanced(&mut self) -> Option<PostprocessorChange> {
        let row = self.selected;
        if row >= 0 && self.actions.get(row as usize).is_some_and(Value::is_string) {
            let _ = self.editable_action(row as usize);
        }
        if row >= 0 {
            let _ = self.commit(row);
        }
        let name = if row >= 0 {
            self.resolved(row)
                .get("name")
                .map(value_text)
                .unwrap_or_default()
        } else {
            String::new()
        };
        Some(PostprocessorChange::Advanced {
            site: self.site.clone(),
            name,
            row: row.max(0),
        })
    }
}

/// Sorted list of sites that have saved actions, for callers that only
/// have a config document.
pub fn sites_with_actions(config: &Map<String, Value>) -> Vec<String> {
    config
        .get("extractor")
        .and_then(Value::as_object)
        .map(|extractor| {
            extractor
                .iter()
                .filter(|(_, block)| block.get("postprocessors").is_some())
                .map(|(site, _)| site.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default()
}

/// Group titles by event for display helpers (`ordered within each event`).
pub fn actions_by_event(
    actions: &[Value],
    config: &Map<String, Value>,
) -> BTreeMap<String, Vec<String>> {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for action in actions {
        let resolved = resolved_postprocessor_action(config, action, None);
        let event = option_or(&resolved, "event", "file");
        grouped
            .entry(event)
            .or_default()
            .push(action_title(&resolved, false));
    }
    grouped
}

// ---------------------------------------------------------------------------
// Slint glue (opener functions for the Composer dialog)
// ---------------------------------------------------------------------------

use crate::app::{AppWindow, PostprocessorProps};
use slint::ComponentHandle;

fn shared_strings(items: &[String]) -> slint::ModelRc<slint::SharedString> {
    let values: Vec<slint::SharedString> = items
        .iter()
        .map(|item| slint::SharedString::from(item.as_str()))
        .collect();
    slint::ModelRc::new(slint::VecModel::from(values))
}

fn index_of(items: &[String], value: &str) -> i32 {
    items
        .iter()
        .position(|item| item == value)
        .map_or(0, |index| index as i32)
}

/// Push one editor state into `PostprocessorProps`
/// (`ui/editor_postprocessor.slint`).
pub fn sync_postprocessor(window: &AppWindow, state: &PostprocessorState) {
    let props = window.global::<PostprocessorProps>();
    let indonesian = state.indonesian;
    props.set_indonesian(indonesian);
    props.set_site_model(shared_strings(&state.site_options()));
    props.set_site_index(state.site_index());
    props.set_source_text(state.source_text.as_str().into());
    props.set_shared_text(state.shared_text.as_str().into());
    props.set_shared_visible(state.shared_visible);

    let tasks = state.task_options();
    let task_labels: Vec<String> = tasks.iter().map(|(label, _)| label.clone()).collect();
    props.set_task_model(shared_strings(&task_labels));
    props.set_task_index(state.task_index());
    props.set_task_help_text(state.task_help.as_str().into());

    props.set_action_rows(shared_strings(&state.action_titles));
    props.set_selected_action(state.selected);
    props.set_up_enabled(state.up_enabled);
    props.set_down_enabled(state.down_enabled);
    props.set_remove_enabled(state.remove_enabled);

    props.set_zip_visible(state.zip_visible);
    props.set_zip_keep(state.zip_keep);
    let compression_labels: Vec<String> = state
        .zip_compression_choices
        .iter()
        .map(|key| compression_label(key, indonesian))
        .collect();
    props.set_compression_model(shared_strings(&compression_labels));
    props.set_compression_index(index_of(
        &state.zip_compression_choices,
        &state.zip_compression,
    ));
    props.set_zip_files_text(state.zip_files_text.as_str().into());
    props.set_zip_files_enabled(state.zip_files_enabled);

    props.set_metadata_visible(state.metadata_visible);
    props.set_json_visible(state.json_visible);
    props.set_custom_visible(state.custom_visible);
    let event_labels: Vec<String> = state
        .event_choices
        .iter()
        .map(|key| event_label(key, indonesian))
        .collect();
    props.set_event_model(shared_strings(&event_labels));
    props.set_event_index(index_of(&state.event_choices, &state.event));
    props.set_filename_text(state.filename.as_str().into());
    props.set_filename_placeholder(state.filename_placeholder.as_str().into());
    props.set_name_preview_text(state.name_preview.as_str().into());
    let locations = location_options(indonesian);
    let location_keys: Vec<String> = locations.iter().map(|(key, _)| key.clone()).collect();
    let location_labels: Vec<String> = locations.into_iter().map(|(_, label)| label).collect();
    props.set_location_model(shared_strings(&location_labels));
    props.set_location_index(index_of(&location_keys, &state.location));
    props.set_location_note_text(state.location_note.as_str().into());
    props.set_directory_text(state.directory.as_str().into());
    props.set_directory_read_only(state.directory_read_only);
    props.set_content_text(state.content.as_str().into());
    let indent_styles = indent_style_options(indonesian);
    let indent_keys: Vec<String> = indent_styles.iter().map(|(key, _)| key.clone()).collect();
    let indent_labels: Vec<String> = indent_styles.into_iter().map(|(_, label)| label).collect();
    props.set_indent_style_model(shared_strings(&indent_labels));
    props.set_indent_style_index(index_of(&indent_keys, &state.indent_style));
    props.set_indent_value(state.indent);
    props.set_indent_enabled(state.indent_enabled);
    props.set_ascii_checked(state.ascii);

    props.set_animation_visible(state.animation_visible);
    let formats = animation_format_options(indonesian);
    let format_keys: Vec<String> = formats.iter().map(|(key, _)| key.clone()).collect();
    let format_labels: Vec<String> = formats.into_iter().map(|(_, label)| label).collect();
    props.set_animation_format_model(shared_strings(&format_labels));
    props.set_animation_format_index(index_of(&format_keys, &state.animation_format));
    props.set_animation_keep(state.animation_keep);

    props.set_date_visible(state.date_visible);
    props.set_date_value(state.date_value.as_str().into());
    props.set_result_text(state.result_text.as_str().into());
}

/// Open (initialize and display) one postprocessor editor; returns the
/// state the host keeps for the callbacks.
pub fn open_postprocessor_editor(
    window: &AppWindow,
    sites: Vec<String>,
    config: Value,
    site: &str,
    indonesian: bool,
) -> PostprocessorState {
    let state = PostprocessorState::new(sites, config, site, indonesian);
    sync_postprocessor(window, &state);
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    #[test]
    fn postprocessor_actions_reads_one_level_only() {
        let config = map(&json!({
            "extractor": {
                "postprocessors": [{"name": "hash"}],
                "pixiv": {"postprocessors": [{"name": "metadata", "mode": "json"}]}
            }
        }));
        let (actions, explicit) = postprocessor_actions(&config, "pixiv").expect("pixiv");
        assert_eq!(actions, vec![json!({"name": "metadata", "mode": "json"})]);
        assert!(explicit);
        let (shared, explicit) = postprocessor_actions(&config, "").expect("shared");
        assert_eq!(shared, vec![json!({"name": "hash"})]);
        assert!(explicit);
        let (missing, explicit) = postprocessor_actions(&config, "instagram").expect("missing");
        assert!(missing.is_empty());
        assert!(!explicit);

        // A single object or named action is wrapped in a list.
        let single = map(&json!({"extractor": {"pixiv": {"postprocessors": {"name": "zip"}}}}));
        assert_eq!(
            postprocessor_actions(&single, "pixiv").expect("wrapped").0,
            vec![json!({"name": "zip"})]
        );
        let named = map(&json!({"extractor": {"pixiv": {"postprocessors": "pack"}}}));
        assert_eq!(
            postprocessor_actions(&named, "pixiv").expect("named").0,
            vec![json!("pack")]
        );
        // Explicit null is treated as an absent list, like Python None.
        let null = map(&json!({"extractor": {"pixiv": {"postprocessors": null}}}));
        let (actions, explicit) = postprocessor_actions(&null, "pixiv").expect("null");
        assert!(actions.is_empty());
        assert!(explicit);

        // Invalid values are explained, not guessed.
        let invalid = map(&json!({"extractor": {"pixiv": {"postprocessors": [1, 2]}}}));
        assert!(postprocessor_actions(&invalid, "pixiv").is_err());
        let scalar = map(&json!({"extractor": {"pixiv": {"postprocessors": 5}}}));
        assert!(postprocessor_actions(&scalar, "pixiv").is_err());
    }

    #[test]
    fn action_titles_name_known_kinds_and_keep_unknown_names() {
        let title = |value: Value, indonesian: bool| {
            action_title(value.as_object().expect("action object"), indonesian)
        };
        assert_eq!(
            title(json!({"name": "metadata", "mode": "json"}), false),
            "Save information as JSON"
        );
        assert_eq!(
            title(json!({"name": "metadata"}), false),
            "Save information as JSON"
        );
        assert_eq!(
            title(json!({"name": "zip", "extension": "cbz"}), false),
            "Pack a chapter into CBZ"
        );
        assert_eq!(
            title(json!({"name": "zip"}), false),
            "Pack downloaded files into ZIP"
        );
        assert_eq!(
            title(json!({"name": "ugoira"}), true),
            "Konversi karya animasi"
        );
        assert_eq!(
            title(json!({"name": "custom-thing"}), false),
            "Advanced action: custom-thing"
        );
        assert_eq!(
            title(json!({"name": "custom-thing"}), true),
            "Tindakan lanjutan: custom-thing"
        );
        assert_eq!(title(json!({}), false), "Advanced action: ");
    }

    #[test]
    fn ugoira_settings_match_the_cli_recipes() {
        let mp4 = ugoira_settings("mp4");
        assert_eq!(mp4["extension"], json!("mp4"));
        assert_eq!(mp4["mode"], json!("concat"));
        assert_eq!(mp4["repeat-last-frame"], json!(true));
        assert_eq!(mp4["ffmpeg-twopass"], json!(false));
        assert_eq!(mp4["libx264-prevent-odd"], json!(true));
        assert_eq!(
            mp4["ffmpeg-args"],
            json!([
                "-c:v", "libx264", "-b:v", "5M", "-pix_fmt", "yuv420p", "-an"
            ])
        );
        assert_eq!(ugoira_settings("gif")["repeat-last-frame"], json!(false));
        let zip = ugoira_settings("zip");
        assert_eq!(zip["mode"], json!("archive"));
        assert_eq!(zip["ffmpeg-args"], json!([]));
        assert!(
            ugoira_settings("webm")["ffmpeg-args"]
                .as_array()
                .is_some_and(|args| args.contains(&json!("libvpx-vp9")))
        );
        // Unknown outputs keep the archive-independent defaults without panicking.
        assert_eq!(ugoira_settings("odd")["ffmpeg-args"], json!([]));
    }

    #[test]
    fn site_views_include_extractor_families_and_page_types() {
        let aibooru = site_views("aibooru");
        assert!(
            aibooru
                .iter()
                .any(|view| view.basecategory == "danbooru" && view.subcategory == "post"),
            "{aibooru:?}"
        );
        let pixiv = site_views("pixiv");
        assert!(
            pixiv
                .iter()
                .any(|view| view.basecategory == "pixiv" && view.subcategory == "favorite")
        );
        assert!(site_views("not-a-real-site").is_empty());
    }

    #[test]
    fn extractor_filter_matches_gallery_dl_semantics() {
        let view = |category: &str, base: &str, sub: &str| SiteView {
            category: category.to_owned(),
            basecategory: base.to_owned(),
            subcategory: sub.to_owned(),
        };
        let pixiv_post = view("pixiv", "pixiv", "post");
        let pixiv_favorite = view("pixiv", "pixiv", "favorite");
        let aibooru_post = view("aibooru", "danbooru", "post");

        let filter = ExtractorFilter::new(&["pixiv".to_owned()], false);
        assert!(filter.matches(&pixiv_post));
        assert!(!filter.matches(&aibooru_post));

        // Base category matching is case-insensitive in this port.
        let filter = ExtractorFilter::new(&["Danbooru".to_owned()], false);
        assert!(filter.matches(&aibooru_post));
        assert!(!filter.matches(&pixiv_post));

        let filter = ExtractorFilter::new(&["pixiv:favorite".to_owned()], false);
        assert!(filter.matches(&pixiv_favorite));
        assert!(!filter.matches(&pixiv_post));

        // Multiple entries combine like gallery-dl's list form.
        let filter = ExtractorFilter::new(&["pixiv".to_owned(), "instagram".to_owned()], false);
        assert!(filter.matches(&pixiv_post));
        assert!(!filter.matches(&aibooru_post));

        // Negated (blacklist) filters invert each test and require all.
        let filter = ExtractorFilter::new(&["pixiv".to_owned()], true);
        assert!(!filter.matches(&pixiv_post));
        assert!(filter.matches(&aibooru_post));

        // No entries: whitelist matches nothing, blacklist matches all.
        assert!(!ExtractorFilter::new(&[], false).matches(&pixiv_post));
        assert!(ExtractorFilter::new(&[], true).matches(&pixiv_post));

        // Category and page tests combine with `all` when negated.
        let filter = ExtractorFilter::new(&["pixiv".to_owned(), ":favorite".to_owned()], true);
        assert!(!filter.matches(&pixiv_favorite)); // both tests match -> excluded
        assert!(!filter.matches(&pixiv_post)); // category matches -> excluded
    }

    #[test]
    fn site_scope_matches_the_python_examples() {
        let config = map(&json!({
            "postprocessor": {"tags": {"name": "metadata", "mode": "tags", "whitelist": ["Danbooru"]}}
        }));
        assert_eq!(
            postprocessor_site_scope(&config, &json!("tags"), "aibooru").0,
            "all"
        );
        assert_eq!(
            postprocessor_site_scope(&config, &json!("tags"), "instagram").0,
            "excluded"
        );
        assert_eq!(
            postprocessor_site_scope(
                &Map::new(),
                &json!({"name": "mtime", "whitelist": ["pixiv:favorite"]}),
                "pixiv"
            ),
            ("some".to_owned(), vec!["favorite".to_owned()])
        );
        assert_eq!(
            postprocessor_site_scope(
                &Map::new(),
                &json!({"name": "mtime", "blacklist": ["pixiv"]}),
                "pixiv"
            )
            .0,
            "excluded"
        );
        assert_eq!(
            postprocessor_site_scope(
                &Map::new(),
                &json!({"name": "mtime", "whitelist": []}),
                "pixiv"
            )
            .0,
            "all"
        );
        // The root override replaces local postprocessor-options.
        let mut config = json!({
            "postprocessor-options": {"keep-files": true},
            "extractor": {"pixiv": {"postprocessor-options": {"whitelist": ["pixiv"]}}}
        });
        let action = json!({"name": "mtime", "whitelist": ["instagram"]});
        assert_eq!(
            postprocessor_site_scope(&map(&config), &action, "pixiv").0,
            "excluded"
        );
        config["postprocessor-options"] = Value::Null;
        assert_eq!(
            postprocessor_site_scope(&map(&config), &action, "pixiv").0,
            "excluded"
        );
    }

    #[test]
    fn option_tables_have_python_labels_and_unknown_entries() {
        assert_eq!(compression_options(false)[0].0, "zip");
        assert_eq!(
            compression_label("store", true),
            "Simpan tanpa kompresi (cepat)"
        );
        assert_eq!(compression_label("custom-level", false), "custom-level");
        assert_eq!(event_options(false).len(), 4);
        assert_eq!(
            event_label("post", true),
            "Satu file informasi per postingan (saat mulai)"
        );
        assert_eq!(event_label("init", false), "Custom event (preserved)");
        assert_eq!(indent_style_options(false)[1].0, "tabs");
        assert_eq!(location_options(true)[2].0, "custom");
        assert_eq!(animation_format_options(false)[0].0, "mp4");
    }

    #[test]
    fn editor_loads_the_selected_site_action() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "metadata", "mode": "json", "event": "post", "filename": "{title} [{id}].json", "indent": 2, "ascii": false, "custom-field": "keep"}
        ]}}});
        let mut state = PostprocessorState::new(
            vec!["pixiv".to_owned(), "instagram".to_owned()],
            config,
            "pixiv",
            false,
        );
        assert_eq!(state.event, "post");
        assert_eq!(state.filename, "{title} [{id}].json");
        assert_eq!(state.indent, 2);
        assert_eq!(state.indent_style, "spaces");
        assert!(!state.ascii);
        assert!(state.name_preview.contains("Artwork [12345].json"));
        assert!(state.metadata_visible);
        assert!(state.json_visible);
        assert!(!state.custom_visible);
        assert!(!state.shared_visible);
        assert_eq!(state.site_index(), 1);

        state.indent = 4;
        state.edit_metadata("indent").expect("indent change");
        let stored = state.config["extractor"]["pixiv"]["postprocessors"][0]
            .as_object()
            .expect("action");
        assert_eq!(stored.get("indent"), Some(&json!(4)));
        assert_eq!(stored.get("custom-field"), Some(&json!("keep")));
    }

    #[test]
    fn adding_and_editing_zip_actions() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": []}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        state.task = "zip".to_owned();
        let changes = state.add_action();
        assert!(!changes.is_empty());
        assert_eq!(state.actions.len(), 1);
        let action = state.actions[0].as_object().expect("zip action");
        assert_eq!(action.get("keep-files"), Some(&json!(true)));
        assert_eq!(action.get("compression"), Some(&json!("zip")));

        state.zip_keep = false;
        state.edit_zip("keep-files").expect("keep change");
        assert!(state.result_text.contains("removed"));

        state.zip_files_text = "info.json\ntags.txt\ninfo.json".to_owned();
        state.edit_zip("files").expect("files change");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["files"],
            json!(["info.json", "tags.txt"])
        );
        // The raw text (including duplicates and blank lines) is kept while typing.
        assert_eq!(state.zip_files_text, "info.json\ntags.txt\ninfo.json");
    }

    #[test]
    fn named_preset_edit_preserves_the_saved_definition() {
        let config = json!({
            "postprocessor": {"pack": {"name": "zip", "files": ["info.json"], "mode": "safe"}},
            "extractor": {"mangadex": {"postprocessors": ["pack"]}}
        });
        let mut state =
            PostprocessorState::new(vec!["mangadex".to_owned()], config, "mangadex", false);
        assert_eq!(state.action_titles.len(), 1);
        assert!(state.action_titles[0].contains("· saved: pack"));
        state.zip_files_text = "info.json\nnotes.txt".to_owned();
        state.edit_zip("files").expect("edited named preset");
        assert_eq!(
            state.config["extractor"]["mangadex"]["postprocessors"],
            json!([{"type": "pack", "files": ["info.json", "notes.txt"]}])
        );
        assert_eq!(
            state.config["postprocessor"],
            json!({"pack": {"name": "zip", "files": ["info.json"], "mode": "safe"}})
        );
    }

    #[test]
    fn metadata_content_field_follows_the_resolved_action() {
        let config = json!({"extractor": {"deviantart": {"postprocessors": [
            {"name": "metadata", "mode": "custom", "content-format": "{description}"}
        ]}}});
        let mut state =
            PostprocessorState::new(vec!["deviantart".to_owned()], config, "deviantart", false);
        assert!(state.custom_visible);
        assert_eq!(state.content, "{description}");
        state.content = "{description}\nSource: {url}\n".to_owned();
        state.edit_metadata("content").expect("content change");
        let action = state.config["extractor"]["deviantart"]["postprocessors"][0]
            .as_object()
            .expect("action");
        assert_eq!(
            action.get("content-format"),
            Some(&json!("{description}\nSource: {url}\n"))
        );

        // An action with `format` keeps using it.
        let config = json!({"extractor": {"twitter": {"postprocessors": [
            {"name": "metadata", "mode": "custom", "format": "{content}"}
        ]}}});
        let mut state =
            PostprocessorState::new(vec!["twitter".to_owned()], config, "twitter", false);
        state.content = "Caption".to_owned();
        state.edit_metadata("content").expect("format change");
        assert_eq!(
            state.config["extractor"]["twitter"]["postprocessors"][0]["format"],
            json!("Caption")
        );
    }

    #[test]
    fn indentation_style_and_ascii_edit_the_action() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "metadata", "mode": "json", "indent": 2, "ascii": false}
        ]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        state.indent_style = "tabs".to_owned();
        state.edit_metadata("indent-style").expect("tabs");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["indent"],
            json!("\t")
        );
        state.ascii = true;
        state.edit_metadata("ascii").expect("ascii");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["ascii"],
            json!(true)
        );
        // The custom style is preserved without touching the action.
        state.indent_style = "custom".to_owned();
        assert!(state.edit_metadata("indent-style").is_none());
    }

    #[test]
    fn metadata_location_and_directory_edits() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "metadata", "mode": "json", "directory": ["."], "indent": 2}
        ]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        assert_eq!(state.location, "download");
        state.location = "base".to_owned();
        state.change_metadata_location().expect("base location");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["base-directory"],
            json!(true)
        );
        state.location = "custom".to_owned();
        assert!(state.change_metadata_location().is_none());
        state
            .choose_metadata_root(Some("D:/metadata"))
            .expect("chosen folder");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["base-directory"],
            json!("D:/metadata")
        );
        state.directory = "metadata\n{category}".to_owned();
        state.edit_metadata("directory").expect("directory change");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["directory"],
            json!(["metadata", "{category}"])
        );
        assert_eq!(state.directory, "metadata\n{category}");
    }

    #[test]
    fn animation_edits_update_the_action() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "ugoira", "extension": "mp4", "mode": "concat",
             "ffmpeg-args": ["-c:v", "libx264", "-b:v", "5M", "-pix_fmt", "yuv420p", "-an"],
             "keep-files": true}
        ]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        assert!(state.animation_visible);
        assert_eq!(state.animation_format, "mp4");
        state.animation_format = "gif".to_owned();
        state.edit_animation("format").expect("gif format");
        let action = state.config["extractor"]["pixiv"]["postprocessors"][0]
            .as_object()
            .expect("action");
        assert_eq!(action.get("extension"), Some(&json!("gif")));
        assert_eq!(action.get("repeat-last-frame"), Some(&json!(false)));
        state.animation_keep = false;
        state.edit_animation("keep-files").expect("keep change");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["keep-files"],
            json!(false)
        );
    }

    #[test]
    fn date_edits_update_the_action() {
        let config = json!({"extractor": {"instagram": {"postprocessors": [
            {"name": "mtime", "value": "{date}"}
        ]}}});
        let mut state =
            PostprocessorState::new(vec!["instagram".to_owned()], config, "instagram", false);
        assert!(state.date_visible);
        state.date_value = "{status[date]}".to_owned();
        state.edit_date("{status[date]}").expect("date change");
        assert_eq!(
            state.config["extractor"]["instagram"]["postprocessors"][0]["value"],
            json!("{status[date]}")
        );
    }

    #[test]
    fn adding_ugoira_requests_original_mode() {
        let config = json!({
            "extractor": {"pixiv": {"ugoira": "mp4"}, "danbooru": {"ugoira": "original"}}
        });
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "", false);
        state.task = "ugoira".to_owned();
        let changes = state.add_action();
        let settings: Vec<&PostprocessorChange> = changes
            .iter()
            .filter(|change| matches!(change, PostprocessorChange::Setting { .. }))
            .collect();
        // Shared target plus the pixiv override that is not original.
        assert_eq!(settings.len(), 2);
        assert!(matches!(
            settings[0],
            PostprocessorChange::Setting { site, key, value }
                if site.is_empty() && key == "ugoira" && value == &json!("original")
        ));
        assert!(matches!(
            settings[1],
            PostprocessorChange::Setting { site, .. } if site == "pixiv"
        ));
        let last = state
            .actions
            .last()
            .and_then(Value::as_object)
            .expect("action");
        assert_eq!(last.get("name"), Some(&json!("ugoira")));
        assert_eq!(last.get("keep-files"), Some(&json!(true)));
        assert_eq!(last.get("whitelist"), Some(&json!(["pixiv", "danbooru"])));

        // Unsupported target is explained, not changed.
        state.site = "instagram".to_owned();
        let before = state.actions.len();
        assert!(state.add_action().is_empty());
        assert_eq!(state.actions.len(), before);
        assert!(state.task_help.contains("Pixiv"));
    }

    #[test]
    fn use_default_removes_only_the_target_list() {
        let config = json!({"extractor": {
            "pixiv": {"metadata": true},
            "instagram": {"postprocessors": [{"name": "zip"}]}
        }});
        let mut state =
            PostprocessorState::new(vec!["instagram".to_owned()], config, "instagram", false);
        let change = state.use_default();
        assert_eq!(
            change,
            PostprocessorChange::RemoveActions {
                site: "instagram".to_owned()
            }
        );
        assert!(
            state.config["extractor"]["instagram"]
                .get("postprocessors")
                .is_none()
        );
        assert_eq!(
            state.config["extractor"]["pixiv"],
            json!({"metadata": true})
        );
        assert!(state.actions.is_empty());
    }

    #[test]
    fn title_filename_uses_mode_extension() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "metadata", "mode": "tags"}
        ]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        state.use_title_filename();
        assert_eq!(state.filename, "{title} [{id}].txt");
        // The host applies the text through edit_metadata (Python's
        // textChanged signal).
        state.edit_metadata("filename").expect("filename applied");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["filename"],
            json!("{title} [{id}].txt")
        );
    }

    #[test]
    fn moving_and_removing_actions() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [
            {"name": "metadata", "mode": "json"},
            {"name": "zip"}
        ]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        assert_eq!(state.selected, 0);
        state.move_action(1).expect("moved");
        assert_eq!(
            state.config["extractor"]["pixiv"]["postprocessors"][0]["name"],
            json!("zip")
        );
        assert_eq!(state.selected, 1);
        state.remove_action().expect("removed");
        assert_eq!(state.actions.len(), 1);
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn site_selection_reloads_actions_and_shared_text() {
        let config = json!({"extractor": {
            "postprocessors": [
                {"name": "hash"},
                {"name": "zip", "whitelist": ["pixiv:favorite"]}
            ],
            "pixiv": {"postprocessors": [{"name": "zip"}]}
        }});
        let mut state = PostprocessorState::new(
            vec!["pixiv".to_owned(), "instagram".to_owned()],
            config,
            "pixiv",
            false,
        );
        assert!(state.shared_visible);
        assert!(state.shared_text.contains("Only on page types: favorite"));
        assert!(
            state
                .shared_text
                .contains("Site actions add to shared actions")
        );
        state.select_site(2); // instagram
        assert!(state.actions.is_empty());
        assert!(state.source_text.contains("No local list yet"));
        state.select_site(0); // all websites
        assert!(!state.shared_visible);
        assert_eq!(state.site_index(), 0);
    }

    #[test]
    fn invalid_action_list_is_explained_in_the_source_label() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [1]}}});
        let state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        assert!(!state.valid);
        assert!(state.source_text.contains("Actions must be objects"));
        assert!(state.actions.is_empty());
    }

    #[test]
    fn explain_task_covers_tasks_presets_and_language() {
        let mut state = PostprocessorState::new(
            Vec::new(),
            json!({"postprocessor": {"saved": {"name": "zip"}}}),
            "",
            false,
        );
        state.task = "zip".to_owned();
        state.explain_task();
        assert!(
            state
                .task_help
                .starts_with("When added with default settings: Example:")
        );
        state.task = "preset:saved".to_owned();
        state.explain_task();
        assert!(state.task_help.contains("named action"));
        state.task = "ugoira".to_owned();
        state.indonesian = true;
        state.explain_task();
        assert!(
            state
                .task_help
                .starts_with("Saat ditambahkan dengan pengaturan awal: ")
        );
        assert!(
            state
                .task_options()
                .iter()
                .any(|(_, key)| key == "preset:saved")
        );
    }

    #[test]
    fn apply_change_edits_only_the_requested_path() {
        let mut config = json!({"extractor": {"pixiv": {"metadata": true}}});
        apply_change(
            &mut config,
            &PostprocessorChange::Actions {
                site: "pixiv".to_owned(),
                actions: vec![json!({"name": "zip"})],
            },
        );
        assert_eq!(
            config["extractor"]["pixiv"]["postprocessors"],
            json!([{"name": "zip"}])
        );
        assert_eq!(config["extractor"]["pixiv"]["metadata"], json!(true));
        apply_change(
            &mut config,
            &PostprocessorChange::RemoveActions {
                site: "pixiv".to_owned(),
            },
        );
        assert!(config["extractor"]["pixiv"].get("postprocessors").is_none());
        apply_change(
            &mut config,
            &PostprocessorChange::Setting {
                site: "pixiv".to_owned(),
                key: "ugoira".to_owned(),
                value: json!("original"),
            },
        );
        assert_eq!(config["extractor"]["pixiv"]["ugoira"], json!("original"));
        // Advanced requests never touch the config.
        let before = config.clone();
        apply_change(
            &mut config,
            &PostprocessorChange::Advanced {
                site: "pixiv".to_owned(),
                name: "zip".to_owned(),
                row: 0,
            },
        );
        assert_eq!(config, before);
    }

    #[test]
    fn actions_group_by_event() {
        let config = map(&json!({}));
        let actions = vec![
            json!({"name": "metadata", "mode": "json", "event": "post"}),
            json!({"name": "zip"}),
            json!({"name": "mtime", "event": "post"}),
        ];
        let grouped = actions_by_event(&actions, &config);
        assert_eq!(grouped["post"].len(), 2);
        assert_eq!(grouped["file"], vec!["Pack downloaded files into ZIP"]);
        let stored = map(&json!({
            "extractor": {
                "pixiv": {"postprocessors": []},
                "instagram": {"metadata": true}
            }
        }));
        assert_eq!(sites_with_actions(&stored), vec!["pixiv"]);
    }

    #[test]
    fn helper_tables_and_task_index() {
        assert!(truthy(&json!(1)));
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!("")));
        assert!(truthy(&json!([0])));
        let mut state = PostprocessorState::new(Vec::new(), json!({}), "", false);
        assert_eq!(state.site_options(), ["All websites"]);
        state.task = "mtime".to_owned();
        assert_eq!(state.task_index(), 7);
        state.task = "preset:missing".to_owned();
        assert_eq!(state.task_index(), 0);
    }

    #[test]
    fn open_advanced_reports_the_selected_row() {
        let config = json!({"extractor": {"pixiv": {"postprocessors": [{"name": "zip"}]}}});
        let mut state = PostprocessorState::new(vec!["pixiv".to_owned()], config, "pixiv", false);
        let change = state.open_advanced().expect("advanced request");
        assert_eq!(
            change,
            PostprocessorChange::Advanced {
                site: "pixiv".to_owned(),
                name: "zip".to_owned(),
                row: 0
            }
        );
    }
}
