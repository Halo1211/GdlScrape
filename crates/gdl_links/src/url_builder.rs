//! Guided URL recipes ported from `gallery_dl_app/url_builder.py`.
//!
//! The Python module checks its locally built URLs against the installed
//! gallery-dl extractors (`gallery_dl.extractor.find`). A Rust crate cannot
//! embed those Python extractors, so that lookup is injected through
//! [`ExtractorFinder`]: [`build_site_url`] and [`validate_supported_url`]
//! take a finder and reproduce the Python category/subcategory checks with
//! it. Everything that is purely local — the recipe tables, field/example
//! metadata, hints, URL shape validation, and recipe URL construction — is
//! ported directly and exposed as [`build_recipe_url`] and
//! [`validate_url_shape`].
//!
//! Error messages intentionally match the Python `ValueError` texts so the
//! GUI can keep showing the same wording.

use std::fmt;

/// Roots of the booru sites whose recipes use the `index.php` form.
pub const BOORU_V02_ROOTS: &[(&str, &str)] = &[
    ("hypnohub", "https://hypnohub.net"),
    ("rule34", "https://rule34.xxx"),
    ("safebooru", "https://safebooru.org"),
    ("tbib", "https://tbib.org"),
    ("xbooru", "https://xbooru.com"),
    ("gelbooru", "https://gelbooru.com"),
];

/// Supported recipe modes per site, in the Python insertion order.
pub const URL_RECIPE_MODES: &[(&str, &[&str])] = &[
    ("hypnohub", &["tag", "post", "pool", "favorite"]),
    ("rule34", &["tag", "post", "pool", "favorite"]),
    ("safebooru", &["tag", "post", "pool", "favorite"]),
    ("tbib", &["tag", "post", "pool", "favorite"]),
    ("xbooru", &["tag", "post", "pool", "favorite"]),
    ("gelbooru", &["tag", "post", "pool", "favorite"]),
    ("paheal", &["tag", "post"]),
    ("danbooru", &["tag", "post", "pool"]),
    ("e621", &["tag", "post"]),
    ("e926", &["tag", "post"]),
    ("pixiv", &["user", "artwork", "tag"]),
    ("deviantart", &["user", "gallery", "tag"]),
    ("reddit", &["subreddit", "user", "submission"]),
    ("twitter", &["user", "media", "tweet"]),
    ("kemono", &["user", "post"]),
    ("fanbox", &["creator"]),
    ("flickr", &["user", "image"]),
    (
        "instagram",
        &[
            "user",
            "posts",
            "reels",
            "stories",
            "highlights",
            "tagged",
            "post",
            "tag",
        ],
    ),
    (
        "bluesky",
        &["user", "media", "posts", "post", "search", "hashtag"],
    ),
    ("tumblr", &["user", "post", "likes", "search"]),
    ("pinterest", &["user", "board", "pin", "search"]),
    (
        "imgur",
        &[
            "user", "image", "album", "gallery", "favorite", "tag", "search",
        ],
    ),
    (
        "artstation",
        &["user", "artwork", "album", "collection", "likes", "search"],
    ),
    (
        "mangadex",
        &["manga", "chapter", "covers", "list", "author"],
    ),
    ("patreon", &["creator", "post", "collection"]),
    ("coomer", &["user", "post"]),
];

/// English and Indonesian labels for every URL mode key.
pub const URL_MODE_LABELS: &[(&str, (&str, &str))] = &[
    ("url", ("Paste a complete link", "Tempel tautan lengkap")),
    ("user", ("User profile", "Profil pengguna")),
    ("tag", ("Tag search", "Pencarian tag")),
    ("post", ("One post", "Satu postingan")),
    ("pool", ("Image pool", "Kumpulan gambar / pool")),
    ("favorite", ("User favorites", "Favorit pengguna")),
    ("artwork", ("One artwork", "Satu karya")),
    ("gallery", ("User gallery", "Galeri pengguna")),
    (
        "subreddit",
        ("Community / subreddit", "Komunitas / subreddit"),
    ),
    ("submission", ("One Reddit post", "Satu postingan Reddit")),
    ("media", ("User media", "Media pengguna")),
    ("tweet", ("One X/Twitter post", "Satu postingan X/Twitter")),
    ("creator", ("Creator profile", "Profil kreator")),
    ("image", ("One photo", "Satu foto")),
    ("posts", ("User posts", "Postingan pengguna")),
    ("reels", ("User Reels", "Reels pengguna")),
    ("stories", ("User Stories", "Story pengguna")),
    ("highlights", ("User Highlights", "Sorotan pengguna")),
    (
        "tagged",
        (
            "Posts tagging this user",
            "Postingan yang menandai pengguna",
        ),
    ),
    ("search", ("Search", "Pencarian")),
    ("hashtag", ("Hashtag", "Hashtag")),
    ("likes", ("Liked posts", "Postingan yang disukai")),
    ("board", ("One board", "Satu papan / board")),
    ("pin", ("One pin", "Satu pin")),
    ("album", ("One album", "Satu album")),
    ("collection", ("One collection", "Satu koleksi")),
    ("manga", ("Manga title", "Judul manga")),
    ("chapter", ("One chapter", "Satu bab")),
    ("covers", ("Cover artwork", "Gambar sampul")),
    ("list", ("Reading list", "Daftar bacaan")),
    ("author", ("Author's manga", "Manga dari penulis")),
];

/// Errors mirroring the Python `ValueError` messages of `url_builder.py`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlBuilderError {
    /// `Paste one complete URL without spaces`
    PasteWithoutSpaces,
    /// `Use a complete http:// or https:// website URL`
    InvalidWebsiteUrl,
    /// `Use a valid URL port`
    ///
    /// Python raises this inside its `try` block, but the surrounding
    /// `except` immediately rewraps it as [`Self::InvalidWebsiteUrl`], so
    /// callers never observe it. The variant is kept for parity with the
    /// source text.
    InvalidUrlPort,
    /// `The installed gallery-dl does not recognize this URL`
    UnrecognizedUrl,
    /// `This URL belongs to {found}; choose that website or automatic detection`
    WrongSite {
        /// Category reported by the extractor finder.
        found_category: String,
    },
    /// `Choose a supported site and URL type`
    UnsupportedSiteMode,
    /// `Enter a single-line target`
    SingleLineTarget,
    /// `Target is too long`
    TargetTooLong,
    /// `_components` failures: `Enter service:user-id:post-id` for three
    /// components, otherwise `Enter name:id`.
    InvalidComponents {
        /// Number of colon-separated components that were expected.
        count: usize,
    },
    /// `Enter a positive numeric ID`
    PositiveNumericId,
    /// `Enter a positive numeric Pixiv user ID`
    PixivUserId,
    /// `Enter a subreddit or username without spaces`
    SubredditOrUsername,
    /// `Enter a positive numeric tweet ID`
    TweetId,
    /// `Enter a valid X/Twitter handle`
    TwitterHandle,
    /// `Enter a positive numeric Flickr image ID`
    FlickrImageId,
    /// `Enter one Instagram hashtag without spaces`
    InstagramHashtag,
    /// `Enter the post code from /p/CODE/ or paste the complete link`
    InstagramPostCode,
    /// `Enter a valid Instagram username`
    InstagramUsername,
    /// `Enter a Bluesky handle or DID and a post ID`
    BlueskyPostId,
    /// `Enter a full Bluesky handle (artist.bsky.social) or DID (did:plc:…)`
    BlueskyHandle,
    /// `Enter the Tumblr blog name without .tumblr.com`
    TumblrBlog,
    /// `Enter a positive numeric Tumblr post ID`
    TumblrPostId,
    /// `Enter a Pinterest username without spaces`
    PinterestUsername,
    /// `Enter the complete MangaDex UUID from the page URL`
    MangaDexUuid,
    /// `Enter a 5- or 7-character Imgur code`
    ImgurCode,
    /// `Enter an Imgur username`
    ImgurUsername,
    /// `Enter the artwork code from /artwork/CODE`
    ArtStationArtworkCode,
    /// `Enter an ArtStation username`
    ArtStationUsername,
    /// `Enter a positive numeric album or collection ID`
    ArtStationItemId,
    /// `Enter a Patreon creator name`
    PatreonCreator,
    /// `Enter a positive numeric Patreon ID`
    PatreonId,
    /// `Unsupported URL recipe`
    UnsupportedRecipe,
    /// `The installed gallery-dl has no matching extractor for this URL`
    NoMatchingExtractor,
}

impl fmt::Display for UrlBuilderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasteWithoutSpaces => write!(f, "Paste one complete URL without spaces"),
            Self::InvalidWebsiteUrl => {
                write!(f, "Use a complete http:// or https:// website URL")
            }
            Self::InvalidUrlPort => write!(f, "Use a valid URL port"),
            Self::UnrecognizedUrl => {
                write!(f, "The installed gallery-dl does not recognize this URL")
            }
            Self::WrongSite { found_category } => write!(
                f,
                "This URL belongs to {found_category}; choose that website or automatic detection"
            ),
            Self::UnsupportedSiteMode => write!(f, "Choose a supported site and URL type"),
            Self::SingleLineTarget => write!(f, "Enter a single-line target"),
            Self::TargetTooLong => write!(f, "Target is too long"),
            Self::InvalidComponents { count } => {
                if *count == 3 {
                    write!(f, "Enter service:user-id:post-id")
                } else {
                    write!(f, "Enter name:id")
                }
            }
            Self::PositiveNumericId => write!(f, "Enter a positive numeric ID"),
            Self::PixivUserId => write!(f, "Enter a positive numeric Pixiv user ID"),
            Self::SubredditOrUsername => {
                write!(f, "Enter a subreddit or username without spaces")
            }
            Self::TweetId => write!(f, "Enter a positive numeric tweet ID"),
            Self::TwitterHandle => write!(f, "Enter a valid X/Twitter handle"),
            Self::FlickrImageId => write!(f, "Enter a positive numeric Flickr image ID"),
            Self::InstagramHashtag => {
                write!(f, "Enter one Instagram hashtag without spaces")
            }
            Self::InstagramPostCode => {
                write!(
                    f,
                    "Enter the post code from /p/CODE/ or paste the complete link"
                )
            }
            Self::InstagramUsername => write!(f, "Enter a valid Instagram username"),
            Self::BlueskyPostId => {
                write!(f, "Enter a Bluesky handle or DID and a post ID")
            }
            Self::BlueskyHandle => write!(
                f,
                "Enter a full Bluesky handle (artist.bsky.social) or DID (did:plc:…)"
            ),
            Self::TumblrBlog => {
                write!(f, "Enter the Tumblr blog name without .tumblr.com")
            }
            Self::TumblrPostId => write!(f, "Enter a positive numeric Tumblr post ID"),
            Self::PinterestUsername => {
                write!(f, "Enter a Pinterest username without spaces")
            }
            Self::MangaDexUuid => {
                write!(f, "Enter the complete MangaDex UUID from the page URL")
            }
            Self::ImgurCode => write!(f, "Enter a 5- or 7-character Imgur code"),
            Self::ImgurUsername => write!(f, "Enter an Imgur username"),
            Self::ArtStationArtworkCode => {
                write!(f, "Enter the artwork code from /artwork/CODE")
            }
            Self::ArtStationUsername => write!(f, "Enter an ArtStation username"),
            Self::ArtStationItemId => {
                write!(f, "Enter a positive numeric album or collection ID")
            }
            Self::PatreonCreator => write!(f, "Enter a Patreon creator name"),
            Self::PatreonId => write!(f, "Enter a positive numeric Patreon ID"),
            Self::UnsupportedRecipe => write!(f, "Unsupported URL recipe"),
            Self::NoMatchingExtractor => write!(
                f,
                "The installed gallery-dl has no matching extractor for this URL"
            ),
        }
    }
}

impl std::error::Error for UrlBuilderError {}

/// One extractor match, mirroring the attributes `url_builder.py` reads
/// from a gallery-dl extractor instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractorMatch {
    /// Extractor `category` (for example `twitter`).
    pub category: String,
    /// Extractor `subcategory` (for example `post`).
    pub subcategory: String,
    /// Extractor `basecategory`; empty when the extractor has none.
    pub basecategory: String,
}

impl ExtractorMatch {
    /// Builds a match without a base category.
    pub fn new(category: impl Into<String>, subcategory: impl Into<String>) -> Self {
        Self {
            category: category.into(),
            subcategory: subcategory.into(),
            basecategory: String::new(),
        }
    }

    /// Builds a match with an explicit base category.
    pub fn with_basecategory(
        category: impl Into<String>,
        subcategory: impl Into<String>,
        basecategory: impl Into<String>,
    ) -> Self {
        Self {
            category: category.into(),
            subcategory: subcategory.into(),
            basecategory: basecategory.into(),
        }
    }
}

/// Lookup replacing `gallery_dl.extractor.find(url)` from Python.
///
/// Implementations must be pure local recognition: no requests, login, or
/// downloads, matching the Python contract.
pub trait ExtractorFinder {
    /// Returns the extractor that recognizes `url`, if any.
    fn find(&self, url: &str) -> Option<ExtractorMatch>;
}

impl<F> ExtractorFinder for F
where
    F: Fn(&str) -> Option<ExtractorMatch>,
{
    fn find(&self, url: &str) -> Option<ExtractorMatch> {
        self(url)
    }
}

/// Returns the `index.php` root for a booru site, if it is one.
pub fn booru_v02_root(site: &str) -> Option<&'static str> {
    BOORU_V02_ROOTS
        .iter()
        .find(|(name, _)| *name == site)
        .map(|(_, root)| *root)
}

/// Returns the supported recipe modes for `site`, if the site has recipes.
pub fn url_recipe_modes(site: &str) -> Option<&'static [&'static str]> {
    URL_RECIPE_MODES
        .iter()
        .find(|(name, _)| *name == site)
        .map(|(_, modes)| *modes)
}

/// Returns the English/Indonesian label pair for a mode key, if defined.
pub fn url_mode_label(mode: &str) -> Option<(&'static str, &'static str)> {
    URL_MODE_LABELS
        .iter()
        .find(|(name, _)| *name == mode)
        .map(|(_, labels)| *labels)
}

/// Whether `mode` is a supported recipe mode for `site`.
pub fn is_supported_recipe(site: &str, mode: &str) -> bool {
    url_recipe_modes(site).is_some_and(|modes| modes.contains(&mode))
}

/// English label, Indonesian label, and illustrative input for each field
/// of a recipe, mirroring `url_recipe_fields`.
///
/// Like the Python original, `site` and `mode` are matched as given (no
/// lowercasing or trimming happens here).
pub fn url_recipe_fields(
    site: &str,
    mode: &str,
) -> Vec<(&'static str, &'static str, &'static str)> {
    if mode == "url" {
        return vec![("Complete URL", "Tautan lengkap", "https://…")];
    }
    if matches!(site, "kemono" | "coomer") {
        let mut fields = vec![
            (
                "Service",
                "Layanan",
                if site == "coomer" {
                    "onlyfans"
                } else {
                    "patreon"
                },
            ),
            (
                "Creator ID / username",
                "ID / nama kreator",
                if site == "coomer" { "artist" } else { "12345" },
            ),
        ];
        if mode == "post" {
            fields.push(("Post ID", "ID postingan", "67890"));
        }
        return fields;
    }
    if site == "mangadex" {
        return vec![(
            "UUID from the page URL",
            "UUID dari URL halaman",
            "12345678-1234-1234-1234-123456789abc",
        )];
    }
    if site == "artstation" && matches!(mode, "album" | "collection") {
        return vec![
            ("Username", "Nama pengguna", "artist"),
            ("Numeric ID", "ID angka", "12345"),
        ];
    }
    if site == "artstation" && mode == "artwork" {
        return vec![("Artwork code", "Kode karya", "abc123")];
    }
    if site == "imgur" && matches!(mode, "image" | "album" | "gallery") {
        return vec![("Image / album code", "Kode gambar / album", "abc12")];
    }
    if site == "patreon" && matches!(mode, "post" | "collection") {
        return vec![("Numeric ID", "ID angka", "12345")];
    }
    // Python precedence: `a or b and c or d` groups as `a or (b and c) or d`.
    if matches!(mode, "submission" | "tweet" | "image")
        || (mode == "post" && matches!(site, "tumblr" | "bluesky"))
        || mode == "board"
    {
        let first = if site == "reddit" {
            ("Subreddit name", "Nama subreddit", "art")
        } else {
            (
                "User / blog",
                "Pengguna / blog",
                if site == "bluesky" {
                    "artist.bsky.social"
                } else {
                    "artist"
                },
            )
        };
        let second = if mode == "board" {
            ("Board name", "Nama papan", "inspiration")
        } else {
            (
                "Post / photo ID",
                "ID postingan / foto",
                if site == "reddit" {
                    "abc123"
                } else if site == "bluesky" {
                    "3lxyzabc12345"
                } else {
                    "12345"
                },
            )
        };
        return vec![first, second];
    }
    if matches!(mode, "tag" | "search" | "hashtag") {
        return vec![(
            "Tags / search words",
            "Tag / kata pencarian",
            if site == "instagram" || mode == "hashtag" {
                "landscape"
            } else {
                "landscape sky"
            },
        )];
    }
    if matches!(mode, "post" | "pool" | "favorite" | "artwork" | "pin") || site == "pixiv" {
        return vec![if site == "instagram" {
            ("Post code", "Kode postingan", "ABC123xyz")
        } else {
            ("Numeric ID", "ID angka", "12345")
        }];
    }
    vec![(
        "Username / handle",
        "Nama pengguna / handle",
        if site == "bluesky" {
            "artist.bsky.social"
        } else {
            "artist"
        },
    )]
}

/// Short input-format hint for a recipe, mirroring `url_recipe_hint`.
///
/// Like the Python original, `site` and `mode` are matched as given.
pub fn url_recipe_hint(site: &str, mode: &str) -> &'static str {
    if matches!(site, "kemono" | "coomer") {
        return if mode == "post" {
            "service:user-id:post-id"
        } else {
            "service:user-id"
        };
    }
    if matches!(site, "reddit" | "twitter" | "flickr")
        && matches!(mode, "submission" | "tweet" | "image")
    {
        return if site == "reddit" {
            "subreddit:post-id"
        } else {
            "user:post-id"
        };
    }
    if matches!(mode, "post" | "pool" | "favorite" | "artwork" | "user") && site == "pixiv" {
        return "numeric ID";
    }
    if site == "mangadex" {
        return "complete UUID from the page URL";
    }
    if site == "artstation" && matches!(mode, "album" | "collection") {
        return "user:numeric-id";
    }
    if site == "imgur" && matches!(mode, "image" | "album" | "gallery") {
        return "5- or 7-character code";
    }
    if matches!(mode, "post" | "pool" | "favorite") {
        return "numeric ID";
    }
    if mode == "tag" {
        return "space-separated tags or search text";
    }
    "name or handle"
}

/// Validates only the URL's local shape; no requests are made.
///
/// This is the extractor-independent half of the Python
/// `validate_supported_url`. Returns the trimmed value. On failure the
/// error is [`UrlBuilderError::PasteWithoutSpaces`] for empty, overlong,
/// or whitespace/control-containing input and
/// [`UrlBuilderError::InvalidWebsiteUrl`] for everything else, mirroring
/// the Python rewrapping of its internal port error.
pub fn validate_url_shape(value: &str) -> Result<String, UrlBuilderError> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > 4096
        || value
            .chars()
            .any(|c| c.is_whitespace() || c < ' ' || c == '\u{7f}')
    {
        return Err(UrlBuilderError::PasteWithoutSpaces);
    }
    if !has_valid_http_shape(value) {
        return Err(UrlBuilderError::InvalidWebsiteUrl);
    }
    Ok(value.to_string())
}

/// Checks a recognized URL against the installed extractors through
/// `finder`, mirroring `validate_supported_url`.
///
/// `site` is the expected website key (`""` for automatic detection); the
/// legacy aliases `kemonoparty` and `coomerparty` map to `kemono` and
/// `coomer`, and a match on either the extractor category or its base
/// category is accepted, exactly as in Python.
pub fn validate_supported_url(
    value: &str,
    site: &str,
    finder: &dyn ExtractorFinder,
) -> Result<(String, String), UrlBuilderError> {
    let value = validate_url_shape(value)?;
    let found = finder
        .find(&value)
        .ok_or(UrlBuilderError::UnrecognizedUrl)?;
    let expected = match site {
        "kemonoparty" => "kemono",
        "coomerparty" => "coomer",
        other => other,
    };
    if !expected.is_empty() && expected != found.category && expected != found.basecategory {
        return Err(UrlBuilderError::WrongSite {
            found_category: found.category.clone(),
        });
    }
    let subcategory = found.subcategory;
    Ok((value, subcategory))
}

/// Builds the recipe URL locally, without any extractor lookup.
///
/// This is the pure construction half of the Python `build_site_url`;
/// mode `url` only gets the local shape validation from
/// [`validate_url_shape`]. Use [`build_site_url`] when the extractor
/// recognition and subcategory result are needed as well.
pub fn build_recipe_url(site: &str, mode: &str, target: &str) -> Result<String, UrlBuilderError> {
    let site = site.trim().to_lowercase();
    let mode = mode.trim().to_lowercase();
    let target = target.trim();
    build_url_local(&site, &mode, target)
}

/// Builds a recipe URL and verifies it against `finder`, returning
/// `(URL, extractor subcategory)` and rejecting unsupported recipes,
/// mirroring the Python `build_site_url`.
pub fn build_site_url(
    site: &str,
    mode: &str,
    target: &str,
    finder: &dyn ExtractorFinder,
) -> Result<(String, String), UrlBuilderError> {
    let site = site.trim().to_lowercase();
    let mode = mode.trim().to_lowercase();
    if mode == "url" {
        return validate_supported_url(target, &site, finder);
    }
    let url = build_url_local(&site, &mode, target.trim())?;
    let found = finder.find(&url);
    match found {
        Some(found) if found.category == site => {
            let subcategory = found.subcategory;
            Ok((url, subcategory))
        }
        _ => Err(UrlBuilderError::NoMatchingExtractor),
    }
}

/// Recipe construction with already-normalized site/mode/target.
fn build_url_local(site: &str, mode: &str, target: &str) -> Result<String, UrlBuilderError> {
    if mode == "url" {
        return validate_url_shape(target);
    }
    if !url_recipe_modes(site).is_some_and(|modes| modes.contains(&mode)) {
        return Err(UrlBuilderError::UnsupportedSiteMode);
    }
    if target.is_empty() || target.contains(['\r', '\n', '\0']) {
        return Err(UrlBuilderError::SingleLineTarget);
    }
    if target.chars().count() > 500 {
        return Err(UrlBuilderError::TargetTooLong);
    }
    let tag = percent_encode(target, "", true);
    let segment = percent_encode(target, "-_~.", false);
    if matches!(mode, "post" | "pool" | "favorite" | "artwork" | "pin")
        && !matches!(
            site,
            "kemono" | "coomer" | "instagram" | "bluesky" | "tumblr" | "imgur" | "artstation"
        )
        && !is_positive_numeric_id(target)
    {
        return Err(UrlBuilderError::PositiveNumericId);
    }

    let url = if let Some(root) = booru_v02_root(site) {
        let (page, action, parameter) = match mode {
            "tag" => ("post", "list", "tags"),
            "post" => ("post", "view", "id"),
            "pool" => ("pool", "show", "id"),
            _ => ("favorites", "view", "id"),
        };
        let value = if mode == "tag" { tag.as_str() } else { target };
        format!("{root}/index.php?page={page}&s={action}&{parameter}={value}")
    } else if site == "paheal" {
        if mode == "tag" {
            format!("https://rule34.paheal.net/post/list/{segment}/1")
        } else {
            format!("https://rule34.paheal.net/post/view/{target}")
        }
    } else if site == "danbooru" {
        if mode == "tag" {
            format!("https://danbooru.donmai.us/posts?tags={tag}")
        } else {
            let page = if mode == "pool" { "pools" } else { "posts" };
            format!("https://danbooru.donmai.us/{page}/{target}")
        }
    } else if matches!(site, "e621" | "e926") {
        if mode == "tag" {
            format!("https://{site}.net/posts?tags={tag}")
        } else {
            format!("https://{site}.net/posts/{target}")
        }
    } else if site == "pixiv" {
        if mode == "user" && !is_positive_numeric_id(target) {
            return Err(UrlBuilderError::PixivUserId);
        }
        if mode == "user" {
            format!("https://www.pixiv.net/en/users/{target}")
        } else if mode == "artwork" {
            format!("https://www.pixiv.net/artworks/{target}")
        } else {
            format!("https://www.pixiv.net/en/tags/{segment}")
        }
    } else if site == "deviantart" {
        if mode == "tag" {
            format!("https://www.deviantart.com/tag/{segment}")
        } else if mode == "gallery" {
            format!("https://www.deviantart.com/{segment}/gallery/")
        } else {
            format!("https://www.deviantart.com/{segment}")
        }
    } else if site == "reddit" {
        if mode == "submission" {
            let parts = components(target, 2, false, false)?;
            let (community, post_id) = match parts.as_slice() {
                [community, post_id] => (community.as_str(), post_id.as_str()),
                _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
            };
            format!("https://www.reddit.com/r/{community}/comments/{post_id}/")
        } else {
            let name = if mode == "subreddit" {
                target.strip_prefix("r/").unwrap_or(target)
            } else {
                target.strip_prefix("u/").unwrap_or(target)
            };
            if !fullmatch_ascii(name, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) {
                return Err(UrlBuilderError::SubredditOrUsername);
            }
            let kind = if mode == "subreddit" { "r" } else { "user" };
            format!("https://www.reddit.com/{kind}/{name}/")
        }
    } else if site == "twitter" {
        let owned: Vec<String>;
        let handle: &str;
        let built = if mode == "tweet" {
            owned = components(target, 2, true, false)?;
            let (raw_handle, tweet_id) = match owned.as_slice() {
                [handle, tweet_id] => (handle.as_str(), tweet_id.as_str()),
                _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
            };
            if !is_positive_numeric_id(tweet_id) {
                return Err(UrlBuilderError::TweetId);
            }
            handle = raw_handle.strip_prefix('@').unwrap_or(raw_handle);
            format!("https://x.com/{handle}/status/{tweet_id}")
        } else {
            handle = target.strip_prefix('@').unwrap_or(target);
            if mode == "media" {
                format!("https://x.com/{handle}/media")
            } else {
                format!("https://x.com/{handle}")
            }
        };
        // Python validates the handle after building (and, for tweets,
        // after the numeric check), which fixes which error wins.
        if !fullmatch_ascii(handle, 1, Some(15), |b| {
            b.is_ascii_alphanumeric() || b == b'_'
        }) {
            return Err(UrlBuilderError::TwitterHandle);
        }
        built
    } else if matches!(site, "kemono" | "coomer") {
        let count = if mode == "post" { 3 } else { 2 };
        let parts = components(target, count, false, true)?;
        let root = if site == "kemono" {
            "https://kemono.cr"
        } else {
            "https://coomer.st"
        };
        let mut url = match parts.as_slice() {
            [service, user, ..] => format!("{root}/{service}/user/{user}"),
            _ => return Err(UrlBuilderError::InvalidComponents { count }),
        };
        if mode == "post" {
            let post_id = match parts.as_slice() {
                [.., post_id] => post_id.as_str(),
                _ => return Err(UrlBuilderError::InvalidComponents { count }),
            };
            url.push_str(&format!("/post/{post_id}"));
        }
        url
    } else if site == "fanbox" {
        format!("https://{segment}.fanbox.cc/")
    } else if site == "flickr" {
        if mode == "image" {
            let parts = components(target, 2, true, false)?;
            let (user, image_id) = match parts.as_slice() {
                [user, image_id] => (user.as_str(), image_id.as_str()),
                _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
            };
            if !is_positive_numeric_id(image_id) {
                return Err(UrlBuilderError::FlickrImageId);
            }
            format!("https://www.flickr.com/photos/{user}/{image_id}")
        } else {
            let user = percent_encode(target, "-_~.@", false);
            format!("https://www.flickr.com/photos/{user}/")
        }
    } else if site == "instagram" {
        if mode == "tag" {
            let name = target.strip_prefix('#').unwrap_or(target);
            if !is_unicode_word(name) {
                return Err(UrlBuilderError::InstagramHashtag);
            }
            let encoded = percent_encode(name, "", false);
            format!("https://www.instagram.com/explore/tags/{encoded}/")
        } else if mode == "post" {
            if !fullmatch_ascii(target, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) {
                return Err(UrlBuilderError::InstagramPostCode);
            }
            format!("https://www.instagram.com/p/{target}/")
        } else {
            let handle = target.strip_prefix('@').unwrap_or(target);
            if !fullmatch_ascii(handle, 1, Some(30), |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
            }) || handle.starts_with('.')
                || handle.ends_with('.')
            {
                return Err(UrlBuilderError::InstagramUsername);
            }
            if mode == "stories" {
                format!("https://www.instagram.com/stories/{handle}/")
            } else if mode == "user" {
                format!("https://www.instagram.com/{handle}/")
            } else {
                format!("https://www.instagram.com/{handle}/{mode}/")
            }
        }
    } else if site == "bluesky" {
        if mode == "search" {
            format!("https://bsky.app/search?q={tag}")
        } else if mode == "hashtag" {
            let name = target.strip_prefix('#').unwrap_or(target);
            let encoded = percent_encode(name, "", false);
            format!("https://bsky.app/hashtag/{encoded}")
        } else {
            // rpartition semantics: split at the last ':' so DID handles
            // containing colons stay intact. ':' is ASCII, so the indexes
            // are char boundaries.
            let (raw_handle, post_id) = if mode == "post" {
                match target.rfind(':') {
                    Some(index) => (&target[..index], &target[index + 1..]),
                    None => return Err(UrlBuilderError::BlueskyPostId),
                }
            } else {
                (target, "")
            };
            if mode == "post" && !fullmatch_ascii(post_id, 1, None, |b| b.is_ascii_alphanumeric()) {
                return Err(UrlBuilderError::BlueskyPostId);
            }
            let handle = raw_handle.strip_prefix('@').unwrap_or(raw_handle);
            if !is_bluesky_handle_or_did(handle) {
                return Err(UrlBuilderError::BlueskyHandle);
            }
            if mode == "post" {
                format!("https://bsky.app/profile/{handle}/post/{post_id}")
            } else if mode == "user" {
                format!("https://bsky.app/profile/{handle}")
            } else {
                format!("https://bsky.app/profile/{handle}/{mode}")
            }
        }
    } else if site == "tumblr" {
        if mode == "search" {
            format!("https://www.tumblr.com/search/{segment}")
        } else {
            let owned: Vec<String>;
            let (blog, post_id): (&str, &str) = if mode == "post" {
                owned = components(target, 2, false, false)?;
                match owned.as_slice() {
                    [blog, post_id] => (blog.as_str(), post_id.as_str()),
                    _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
                }
            } else {
                (target.strip_prefix('@').unwrap_or(target), "")
            };
            if !fullmatch_ascii(blog, 1, None, |b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(UrlBuilderError::TumblrBlog);
            }
            if !post_id.is_empty() && !is_positive_numeric_id(post_id) {
                return Err(UrlBuilderError::TumblrPostId);
            }
            if mode == "post" {
                format!("https://{blog}.tumblr.com/post/{post_id}")
            } else if mode == "likes" {
                format!("https://{blog}.tumblr.com/likes")
            } else {
                format!("https://{blog}.tumblr.com/")
            }
        }
    } else if site == "pinterest" {
        if mode == "search" {
            format!("https://www.pinterest.com/search/pins/?q={tag}")
        } else if mode == "pin" {
            format!("https://www.pinterest.com/pin/{target}/")
        } else {
            let owned: Vec<String>;
            let (handle, board): (&str, &str) = if mode == "board" {
                owned = components(target, 2, false, false)?;
                match owned.as_slice() {
                    [handle, board] => (handle.as_str(), board.as_str()),
                    _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
                }
            } else {
                (target.strip_prefix('@').unwrap_or(target), "")
            };
            if !fullmatch_ascii(handle, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) {
                return Err(UrlBuilderError::PinterestUsername);
            }
            if mode == "board" {
                format!("https://www.pinterest.com/{handle}/{board}/")
            } else {
                format!("https://www.pinterest.com/{handle}/")
            }
        }
    } else if site == "mangadex" {
        if !is_mangadex_uuid(target) {
            return Err(UrlBuilderError::MangaDexUuid);
        }
        let page = if matches!(mode, "manga" | "covers") {
            "title"
        } else {
            mode
        };
        let lowered = target.to_lowercase();
        if mode == "covers" {
            format!("https://mangadex.org/{page}/{lowered}?tab=art")
        } else {
            format!("https://mangadex.org/{page}/{lowered}")
        }
    } else if site == "imgur" {
        if matches!(mode, "image" | "album" | "gallery") {
            let valid_code =
                matches!(target.len(), 5 | 7) && target.bytes().all(|b| b.is_ascii_alphanumeric());
            if !valid_code {
                return Err(UrlBuilderError::ImgurCode);
            }
            let page = match mode {
                "album" => "a/",
                "gallery" => "gallery/",
                _ => "",
            };
            format!("https://imgur.com/{page}{target}")
        } else if mode == "search" {
            format!("https://imgur.com/search?q={tag}")
        } else if mode == "tag" {
            format!("https://imgur.com/t/{segment}")
        } else {
            let handle = target.strip_prefix('@').unwrap_or(target);
            if !fullmatch_ascii(handle, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) || handle.eq_ignore_ascii_case("me")
            {
                return Err(UrlBuilderError::ImgurUsername);
            }
            if mode == "favorite" {
                format!("https://imgur.com/user/{handle}/favorites")
            } else {
                format!("https://imgur.com/user/{handle}")
            }
        }
    } else if site == "artstation" {
        if mode == "search" {
            format!("https://www.artstation.com/search?sort_by=relevance&query={tag}")
        } else if mode == "artwork" {
            if !fullmatch_ascii(target, 1, None, |b| b.is_ascii_alphanumeric()) {
                return Err(UrlBuilderError::ArtStationArtworkCode);
            }
            format!("https://www.artstation.com/artwork/{target}")
        } else {
            let owned: Vec<String>;
            let (handle, item_id): (&str, &str) = if matches!(mode, "album" | "collection") {
                owned = components(target, 2, false, false)?;
                match owned.as_slice() {
                    [handle, item_id] => (handle.as_str(), item_id.as_str()),
                    _ => return Err(UrlBuilderError::InvalidComponents { count: 2 }),
                }
            } else {
                (target.strip_prefix('@').unwrap_or(target), "")
            };
            if !fullmatch_ascii(handle, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) {
                return Err(UrlBuilderError::ArtStationUsername);
            }
            if !item_id.is_empty() && !is_positive_numeric_id(item_id) {
                return Err(UrlBuilderError::ArtStationItemId);
            }
            if !item_id.is_empty() {
                format!("https://www.artstation.com/{handle}/{mode}s/{item_id}")
            } else if mode == "likes" {
                format!("https://www.artstation.com/{handle}/likes")
            } else {
                format!("https://www.artstation.com/{handle}")
            }
        }
    } else if site == "patreon" {
        if mode == "creator" {
            let handle = target.strip_prefix('@').unwrap_or(target);
            if !fullmatch_ascii(handle, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            }) {
                return Err(UrlBuilderError::PatreonCreator);
            }
            format!("https://www.patreon.com/c/{handle}")
        } else {
            if !is_positive_numeric_id(target) {
                return Err(UrlBuilderError::PatreonId);
            }
            let page = if mode == "post" {
                "posts"
            } else {
                "collection"
            };
            format!("https://www.patreon.com/{page}/{target}")
        }
    } else {
        return Err(UrlBuilderError::UnsupportedRecipe);
    };
    Ok(url)
}

/// Splits `value` into trimmed colon-separated components, mirroring the
/// Python `_components` helper. Each component must fully match
/// `[\w` + optional `@`/`.` + `-]+` (Unicode word characters).
fn components(
    value: &str,
    count: usize,
    allow_at: bool,
    allow_dot: bool,
) -> Result<Vec<String>, UrlBuilderError> {
    let parts: Vec<String> = value
        .splitn(count, ':')
        .map(|item| item.trim().to_string())
        .collect();
    let valid = parts.len() == count
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.chars().all(|c| {
                    c == '_'
                        || c == '-'
                        || c.is_alphanumeric()
                        || (allow_at && c == '@')
                        || (allow_dot && c == '.')
                })
        });
    if !valid {
        return Err(UrlBuilderError::InvalidComponents { count });
    }
    Ok(parts)
}

/// Whether `value` is a non-empty ASCII decimal string greater than zero,
/// mirroring Python's `isascii() and isdecimal() and int(value) > 0`
/// without overflow concerns.
fn is_positive_numeric_id(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b != b'0')
}

/// Whether `value` is ASCII with every byte accepted by `allowed` and a
/// byte length inside `min..=max` (`None` max means unbounded).
fn fullmatch_ascii<F: Fn(u8) -> bool>(
    value: &str,
    min: usize,
    max: Option<usize>,
    allowed: F,
) -> bool {
    let len = value.len();
    len >= min && max.is_none_or(|maximum| len <= maximum) && value.bytes().all(allowed)
}

/// Whether `value` is non-empty and consists of Unicode word characters,
/// mirroring a Python `[\w]+` fullmatch.
fn is_unicode_word(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c == '_' || c.is_alphanumeric())
}

/// Whether `value` matches the MangaDex UUID pattern.
fn is_mangadex_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, &byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

/// Whether `value` is a dotted Bluesky handle or a `did:plc:`/`did:web:` DID.
fn is_bluesky_handle_or_did(value: &str) -> bool {
    if let Some(rest) = value.strip_prefix("did:") {
        if let Some(plc) = rest.strip_prefix("plc:") {
            return fullmatch_ascii(plc, 1, None, |b| b.is_ascii_alphanumeric());
        }
        if let Some(web) = rest.strip_prefix("web:") {
            return fullmatch_ascii(web, 1, None, |b| {
                b.is_ascii_alphanumeric() || b == b'.' || b == b'-'
            });
        }
        return false;
    }
    value.contains('.')
        && value.split('.').all(|label| {
            fullmatch_ascii(label, 1, None, |b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Percent-encodes like `urllib.parse.quote`/`quote_plus`: letters,
/// digits, and `_.-~` are never encoded, `extra_safe` bytes pass through,
/// and a space becomes `+` only when `space_as_plus` is set.
fn percent_encode(value: &str, extra_safe: &str, space_as_plus: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' && space_as_plus {
            out.push('+');
        } else if byte.is_ascii_alphanumeric()
            || matches!(byte, b'_' | b'.' | b'-' | b'~')
            || extra_safe.as_bytes().contains(&byte)
        {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whether `port` is a usable URL port: digits only, 1..=65535.
fn is_valid_port(port: &str) -> bool {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // Accumulate manually so arbitrarily long digit strings cannot overflow.
    let mut value: u32 = 0;
    for byte in port.bytes() {
        value = value
            .saturating_mul(10)
            .saturating_add(u32::from(byte - b'0'));
        if value > 65535 {
            // Keep scanning would stay saturated; only the outcome matters.
            return false;
        }
    }
    value != 0
}

/// Local shape check mirroring the `urlsplit` part of Python's
/// `validate_supported_url`: http/https scheme, a hostname, no embedded
/// credentials, and a valid port. Every failure collapses to `false`
/// because Python rewraps all of them into one message.
fn has_valid_http_shape(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let scheme = &value[..colon];
    let mut scheme_chars = scheme.chars();
    let Some(first) = scheme_chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic()
        || !scheme_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let Some(rest) = value[colon + 1..].strip_prefix("//") else {
        return false;
    };
    let netloc_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc = &rest[..netloc_end];
    if netloc.is_empty() {
        return false;
    }
    let (userinfo, hostport) = match netloc.rfind('@') {
        Some(index) => (&netloc[..index], &netloc[index + 1..]),
        None => ("", netloc),
    };
    if !userinfo.is_empty() {
        // Mirrors Python's truthiness checks on username/password: an
        // empty userinfo (`https://@host/`) has neither.
        let (username, password) = match userinfo.split_once(':') {
            Some((username, password)) => (username, Some(password)),
            None => (userinfo, None),
        };
        if !username.is_empty() || password.is_some_and(|p| !p.is_empty()) {
            return false;
        }
    }
    if hostport.is_empty() {
        return false;
    }
    if let Some(bracketed) = hostport.strip_prefix('[') {
        let Some(close) = bracketed.find(']') else {
            return false;
        };
        let literal = &bracketed[..close];
        let (address, zone) = literal
            .split_once('%')
            .map_or((literal, None), |(address, zone)| (address, Some(zone)));
        let is_ipv6 = address.parse::<std::net::Ipv6Addr>().is_ok()
            && zone.is_none_or(|zone| !zone.is_empty() && !zone.contains('%'));
        let is_ipv_future = literal
            .strip_prefix(['v', 'V'])
            .and_then(|versioned| versioned.split_once('.'))
            .is_some_and(|(version, value)| {
                !version.is_empty()
                    && version.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !value.is_empty()
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&byte)
                    })
            });
        if !is_ipv6 && !is_ipv_future {
            return false;
        }
        let after = &bracketed[close + 1..];
        if after.is_empty() {
            return true;
        }
        return after.strip_prefix(':').is_some_and(is_valid_port);
    }
    if hostport.ends_with(':') {
        return false;
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (hostport, None),
    };
    !host.is_empty() && !host.contains([':', '[', ']', '\\']) && port.is_none_or(is_valid_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test double standing in for `gallery_dl.extractor.find`: derives a
    /// category from the URL host and reports a fixed subcategory.
    struct HostStubFinder;

    impl ExtractorFinder for HostStubFinder {
        fn find(&self, url: &str) -> Option<ExtractorMatch> {
            let host = url
                .strip_prefix("https://")
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or("");
            let category = match host {
                "hypnohub.net" => "hypnohub",
                "rule34.xxx" => "rule34",
                "safebooru.org" => "safebooru",
                "tbib.org" => "tbib",
                "xbooru.com" => "xbooru",
                "gelbooru.com" => "gelbooru",
                "rule34.paheal.net" => "paheal",
                "danbooru.donmai.us" => "danbooru",
                "e621.net" => "e621",
                "e926.net" => "e926",
                "www.pixiv.net" => "pixiv",
                "www.deviantart.com" => "deviantart",
                "www.reddit.com" => "reddit",
                "x.com" => "twitter",
                "kemono.cr" => "kemono",
                "coomer.st" => "coomer",
                "www.flickr.com" => "flickr",
                "www.instagram.com" => "instagram",
                "bsky.app" => "bluesky",
                "www.pinterest.com" => "pinterest",
                "mangadex.org" => "mangadex",
                "imgur.com" => "imgur",
                "www.artstation.com" => "artstation",
                "www.patreon.com" => "patreon",
                _ if host.ends_with(".fanbox.cc") => "fanbox",
                _ if host.ends_with(".tumblr.com") => "tumblr",
                _ => return None,
            };
            Some(ExtractorMatch::new(category, "stub-subcategory"))
        }
    }

    fn recipe_ok(site: &str, mode: &str, target: &str) -> String {
        match build_recipe_url(site, mode, target) {
            Ok(url) => url,
            Err(error) => panic!("expected Ok for {site}/{mode}/{target:?}, got {error}"),
        }
    }

    #[test]
    fn constants_match_python_tables() {
        assert_eq!(booru_v02_root("hypnohub"), Some("https://hypnohub.net"));
        assert_eq!(booru_v02_root("gelbooru"), Some("https://gelbooru.com"));
        assert_eq!(booru_v02_root("pixiv"), None);
        assert_eq!(
            url_recipe_modes("rule34"),
            Some(["tag", "post", "pool", "favorite"].as_slice())
        );
        assert_eq!(
            url_recipe_modes("instagram"),
            Some(
                [
                    "user",
                    "posts",
                    "reels",
                    "stories",
                    "highlights",
                    "tagged",
                    "post",
                    "tag",
                ]
                .as_slice()
            )
        );
        assert_eq!(url_recipe_modes("unknown"), None);
        assert!(is_supported_recipe("bluesky", "post"));
        assert!(!is_supported_recipe("bluesky", "pool"));
        assert_eq!(url_mode_label("tag"), Some(("Tag search", "Pencarian tag")));
        assert_eq!(
            url_mode_label("author"),
            Some(("Author's manga", "Manga dari penulis"))
        );
        assert_eq!(url_mode_label("nope"), None);
        // Every recipe mode must have a label, as in Python's UI usage.
        for (_, modes) in URL_RECIPE_MODES {
            for mode in *modes {
                assert!(url_mode_label(mode).is_some(), "missing label for {mode}");
            }
        }
    }

    #[test]
    fn recipe_fields_cover_python_branches() {
        assert_eq!(
            url_recipe_fields("", "url"),
            vec![("Complete URL", "Tautan lengkap", "https://…")]
        );
        assert_eq!(
            url_recipe_fields("kemono", "user"),
            vec![
                ("Service", "Layanan", "patreon"),
                ("Creator ID / username", "ID / nama kreator", "12345"),
            ]
        );
        assert_eq!(
            url_recipe_fields("coomer", "post"),
            vec![
                ("Service", "Layanan", "onlyfans"),
                ("Creator ID / username", "ID / nama kreator", "artist"),
                ("Post ID", "ID postingan", "67890"),
            ]
        );
        assert_eq!(
            url_recipe_fields("mangadex", "chapter"),
            vec![(
                "UUID from the page URL",
                "UUID dari URL halaman",
                "12345678-1234-1234-1234-123456789abc",
            )]
        );
        assert_eq!(
            url_recipe_fields("artstation", "album"),
            vec![
                ("Username", "Nama pengguna", "artist"),
                ("Numeric ID", "ID angka", "12345"),
            ]
        );
        assert_eq!(
            url_recipe_fields("artstation", "artwork"),
            vec![("Artwork code", "Kode karya", "abc123")]
        );
        assert_eq!(
            url_recipe_fields("imgur", "gallery"),
            vec![("Image / album code", "Kode gambar / album", "abc12")]
        );
        assert_eq!(
            url_recipe_fields("patreon", "collection"),
            vec![("Numeric ID", "ID angka", "12345")]
        );
        assert_eq!(
            url_recipe_fields("reddit", "submission"),
            vec![
                ("Subreddit name", "Nama subreddit", "art"),
                ("Post / photo ID", "ID postingan / foto", "abc123"),
            ]
        );
        assert_eq!(
            url_recipe_fields("bluesky", "post"),
            vec![
                ("User / blog", "Pengguna / blog", "artist.bsky.social"),
                ("Post / photo ID", "ID postingan / foto", "3lxyzabc12345"),
            ]
        );
        assert_eq!(
            url_recipe_fields("pinterest", "board"),
            vec![
                ("User / blog", "Pengguna / blog", "artist"),
                ("Board name", "Nama papan", "inspiration"),
            ]
        );
        assert_eq!(
            url_recipe_fields("flickr", "image"),
            vec![
                ("User / blog", "Pengguna / blog", "artist"),
                ("Post / photo ID", "ID postingan / foto", "12345"),
            ]
        );
        assert_eq!(
            url_recipe_fields("danbooru", "tag"),
            vec![(
                "Tags / search words",
                "Tag / kata pencarian",
                "landscape sky",
            )]
        );
        assert_eq!(
            url_recipe_fields("instagram", "tag"),
            vec![("Tags / search words", "Tag / kata pencarian", "landscape")]
        );
        assert_eq!(
            url_recipe_fields("bluesky", "hashtag"),
            vec![("Tags / search words", "Tag / kata pencarian", "landscape")]
        );
        assert_eq!(
            url_recipe_fields("pixiv", "user"),
            vec![("Numeric ID", "ID angka", "12345")]
        );
        assert_eq!(
            url_recipe_fields("instagram", "post"),
            vec![("Post code", "Kode postingan", "ABC123xyz")]
        );
        assert_eq!(
            url_recipe_fields("bluesky", "user"),
            vec![(
                "Username / handle",
                "Nama pengguna / handle",
                "artist.bsky.social",
            )]
        );
        assert_eq!(
            url_recipe_fields("twitter", "user"),
            vec![("Username / handle", "Nama pengguna / handle", "artist",)]
        );
    }

    #[test]
    fn recipe_hints_cover_python_branches() {
        assert_eq!(url_recipe_hint("kemono", "post"), "service:user-id:post-id");
        assert_eq!(url_recipe_hint("coomer", "user"), "service:user-id");
        assert_eq!(url_recipe_hint("reddit", "submission"), "subreddit:post-id");
        assert_eq!(url_recipe_hint("twitter", "tweet"), "user:post-id");
        assert_eq!(url_recipe_hint("flickr", "image"), "user:post-id");
        assert_eq!(url_recipe_hint("pixiv", "user"), "numeric ID");
        assert_eq!(url_recipe_hint("pixiv", "artwork"), "numeric ID");
        assert_eq!(
            url_recipe_hint("pixiv", "tag"),
            "space-separated tags or search text"
        );
        assert_eq!(
            url_recipe_hint("mangadex", "manga"),
            "complete UUID from the page URL"
        );
        assert_eq!(url_recipe_hint("artstation", "album"), "user:numeric-id");
        assert_eq!(url_recipe_hint("imgur", "album"), "5- or 7-character code");
        assert_eq!(url_recipe_hint("danbooru", "pool"), "numeric ID");
        assert_eq!(
            url_recipe_hint("danbooru", "tag"),
            "space-separated tags or search text"
        );
        assert_eq!(url_recipe_hint("reddit", "user"), "name or handle");
        assert_eq!(url_recipe_hint("instagram", "post"), "numeric ID");
    }

    #[test]
    fn every_recipe_example_builds_a_https_url() {
        // Port of test_every_recipe_example_matches_a_local_extractor_...:
        // the example fields joined by ':' must build an https URL for
        // every site/mode. The gallery-dl extractor lookup is replaced by
        // HostStubFinder.
        for (site, modes) in URL_RECIPE_MODES {
            for mode in *modes {
                let target = url_recipe_fields(site, mode)
                    .iter()
                    .map(|field| field.2)
                    .collect::<Vec<_>>()
                    .join(":");
                let url = recipe_ok(site, mode, &target);
                assert!(
                    url.starts_with("https://"),
                    "{site}/{mode} built {url} from {target:?}"
                );
                let built = build_site_url(site, mode, &target, &HostStubFinder);
                match built {
                    Ok((built_url, subcategory)) => {
                        assert_eq!(built_url, url);
                        assert!(!subcategory.is_empty());
                    }
                    Err(error) => {
                        panic!("{site}/{mode} from {target:?} rejected by stub: {error}")
                    }
                }
            }
        }
    }

    #[test]
    fn search_encoding_and_specific_recipes_match_python() {
        // Asserts from test_config_examples_and_links.py.
        assert_eq!(
            recipe_ok("instagram", "reels", "@artist"),
            "https://www.instagram.com/artist/reels/"
        );
        assert!(recipe_ok("pinterest", "search", "landscape sky").contains("landscape+sky"));
        assert!(
            recipe_ok("bluesky", "post", "artist.bsky.social:3lxyzabc12345")
                .ends_with("/post/3lxyzabc12345")
        );
        // quote_plus (tags) vs quote with %20 (segments).
        assert_eq!(
            recipe_ok("danbooru", "tag", "landscape sky&blue"),
            "https://danbooru.donmai.us/posts?tags=landscape+sky%26blue"
        );
        assert_eq!(
            recipe_ok("paheal", "tag", "landscape sky"),
            "https://rule34.paheal.net/post/list/landscape%20sky/1"
        );
        assert_eq!(
            recipe_ok("tumblr", "search", "landscape sky"),
            "https://www.tumblr.com/search/landscape%20sky"
        );
    }

    #[test]
    fn bluesky_accepts_did_and_at_handles() {
        // Port of round11 test_bluesky_accepts_did_and_at_handles.
        assert_eq!(
            recipe_ok("bluesky", "user", "did:plc:abc123"),
            "https://bsky.app/profile/did:plc:abc123"
        );
        assert!(
            recipe_ok("bluesky", "post", "did:plc:abc123:3lxyzabc12345")
                .ends_with("did:plc:abc123/post/3lxyzabc12345")
        );
        assert!(
            recipe_ok("bluesky", "post", "@artist.bsky.social:3lxyzabc12345")
                .ends_with("artist.bsky.social/post/3lxyzabc12345")
        );
        assert_eq!(
            recipe_ok("bluesky", "media", "artist.bsky.social"),
            "https://bsky.app/profile/artist.bsky.social/media"
        );
        assert_eq!(
            recipe_ok("bluesky", "hashtag", "#art"),
            "https://bsky.app/hashtag/art"
        );
    }

    #[test]
    fn malformed_targets_are_rejected() {
        // Port of round11 test_new_recipes_reject_incomplete_or_malformed_targets.
        assert_eq!(
            build_recipe_url("mangadex", "chapter", "not-a-uuid"),
            Err(UrlBuilderError::MangaDexUuid)
        );
        assert_eq!(
            build_recipe_url("imgur", "album", "abc"),
            Err(UrlBuilderError::ImgurCode)
        );
        assert_eq!(
            build_recipe_url("artstation", "album", "artist:abc"),
            Err(UrlBuilderError::ArtStationItemId)
        );
        // patreon/post hits the generic numeric check before its branch.
        assert_eq!(
            build_recipe_url("patreon", "post", "0"),
            Err(UrlBuilderError::PositiveNumericId)
        );
        assert_eq!(
            build_recipe_url("coomer", "post", "onlyfans:artist"),
            Err(UrlBuilderError::InvalidComponents { count: 3 })
        );
        assert_eq!(
            build_recipe_url("bluesky", "post", "artist.bsky.social:bad/id"),
            Err(UrlBuilderError::BlueskyPostId)
        );
    }

    #[test]
    fn representative_recipes_build_exact_urls() {
        assert_eq!(
            recipe_ok("hypnohub", "tag", "landscape sky"),
            "https://hypnohub.net/index.php?page=post&s=list&tags=landscape+sky"
        );
        assert_eq!(
            recipe_ok("rule34", "post", "12345"),
            "https://rule34.xxx/index.php?page=post&s=view&id=12345"
        );
        assert_eq!(
            recipe_ok("gelbooru", "pool", "42"),
            "https://gelbooru.com/index.php?page=pool&s=show&id=42"
        );
        assert_eq!(
            recipe_ok("tbib", "favorite", "7"),
            "https://tbib.org/index.php?page=favorites&s=view&id=7"
        );
        assert_eq!(
            recipe_ok("paheal", "post", "99"),
            "https://rule34.paheal.net/post/view/99"
        );
        assert_eq!(
            recipe_ok("danbooru", "pool", "5"),
            "https://danbooru.donmai.us/pools/5"
        );
        assert_eq!(
            recipe_ok("e621", "post", "123"),
            "https://e621.net/posts/123"
        );
        assert_eq!(
            recipe_ok("pixiv", "user", "12345"),
            "https://www.pixiv.net/en/users/12345"
        );
        assert_eq!(
            recipe_ok("pixiv", "artwork", "67890"),
            "https://www.pixiv.net/artworks/67890"
        );
        assert_eq!(
            recipe_ok("pixiv", "tag", "landscape sky"),
            "https://www.pixiv.net/en/tags/landscape%20sky"
        );
        assert_eq!(
            recipe_ok("deviantart", "gallery", "artist"),
            "https://www.deviantart.com/artist/gallery/"
        );
        assert_eq!(
            recipe_ok("deviantart", "user", "artist"),
            "https://www.deviantart.com/artist"
        );
        assert_eq!(
            recipe_ok("reddit", "subreddit", "r/art"),
            "https://www.reddit.com/r/art/"
        );
        assert_eq!(
            recipe_ok("reddit", "user", "u/artist"),
            "https://www.reddit.com/user/artist/"
        );
        assert_eq!(
            recipe_ok("reddit", "submission", "art:abc123"),
            "https://www.reddit.com/r/art/comments/abc123/"
        );
        assert_eq!(
            recipe_ok("twitter", "user", "@artist"),
            "https://x.com/artist"
        );
        assert_eq!(
            recipe_ok("twitter", "media", "artist"),
            "https://x.com/artist/media"
        );
        assert_eq!(
            recipe_ok("twitter", "tweet", "@artist:12345"),
            "https://x.com/artist/status/12345"
        );
        assert_eq!(
            recipe_ok("kemono", "post", "patreon:12345:67890"),
            "https://kemono.cr/patreon/user/12345/post/67890"
        );
        assert_eq!(
            recipe_ok("coomer", "user", "onlyfans:artist"),
            "https://coomer.st/onlyfans/user/artist"
        );
        assert_eq!(
            recipe_ok("fanbox", "creator", "artist"),
            "https://artist.fanbox.cc/"
        );
        assert_eq!(
            recipe_ok("flickr", "user", "artist@example.com"),
            "https://www.flickr.com/photos/artist@example.com/"
        );
        assert_eq!(
            recipe_ok("flickr", "image", "artist@12345:67890"),
            "https://www.flickr.com/photos/artist@12345/67890"
        );
        assert_eq!(
            recipe_ok("instagram", "stories", "@artist"),
            "https://www.instagram.com/stories/artist/"
        );
        assert_eq!(
            recipe_ok("instagram", "tag", "#landscape"),
            "https://www.instagram.com/explore/tags/landscape/"
        );
        assert_eq!(
            recipe_ok("instagram", "post", "ABC123xyz"),
            "https://www.instagram.com/p/ABC123xyz/"
        );
        assert_eq!(
            recipe_ok("tumblr", "post", "artist:12345"),
            "https://artist.tumblr.com/post/12345"
        );
        assert_eq!(
            recipe_ok("tumblr", "likes", "@artist"),
            "https://artist.tumblr.com/likes"
        );
        assert_eq!(
            recipe_ok("pinterest", "board", "artist:inspiration"),
            "https://www.pinterest.com/artist/inspiration/"
        );
        assert_eq!(
            recipe_ok("pinterest", "pin", "12345"),
            "https://www.pinterest.com/pin/12345/"
        );
        assert_eq!(
            recipe_ok("mangadex", "covers", "12345678-1234-1234-1234-123456789ABC"),
            "https://mangadex.org/title/12345678-1234-1234-1234-123456789abc?tab=art"
        );
        assert_eq!(
            recipe_ok(
                "mangadex",
                "chapter",
                "12345678-1234-1234-1234-123456789abc"
            ),
            "https://mangadex.org/chapter/12345678-1234-1234-1234-123456789abc"
        );
        assert_eq!(
            recipe_ok("imgur", "album", "abc12"),
            "https://imgur.com/a/abc12"
        );
        assert_eq!(
            recipe_ok("imgur", "gallery", "abc1234"),
            "https://imgur.com/gallery/abc1234"
        );
        assert_eq!(
            recipe_ok("imgur", "favorite", "@artist"),
            "https://imgur.com/user/artist/favorites"
        );
        assert_eq!(
            recipe_ok("artstation", "album", "artist:12345"),
            "https://www.artstation.com/artist/albums/12345"
        );
        assert_eq!(
            recipe_ok("artstation", "likes", "artist"),
            "https://www.artstation.com/artist/likes"
        );
        assert_eq!(
            recipe_ok("artstation", "artwork", "abc123"),
            "https://www.artstation.com/artwork/abc123"
        );
        assert_eq!(
            recipe_ok("patreon", "creator", "@artist"),
            "https://www.patreon.com/c/artist"
        );
        assert_eq!(
            recipe_ok("patreon", "collection", "12345"),
            "https://www.patreon.com/collection/12345"
        );
        // Site/mode/target normalization like Python's str().lower().strip().
        assert_eq!(
            recipe_ok(" Pixiv ", "USER", " 12345 "),
            "https://www.pixiv.net/en/users/12345"
        );
    }

    #[test]
    fn branch_validation_errors_match_python_messages() {
        let cases: Vec<((&str, &str, &str), UrlBuilderError)> = vec![
            (
                ("unknownsite", "user", "artist"),
                UrlBuilderError::UnsupportedSiteMode,
            ),
            (
                ("pixiv", "pool", "123"),
                UrlBuilderError::UnsupportedSiteMode,
            ),
            (("pixiv", "user", ""), UrlBuilderError::SingleLineTarget),
            (
                ("pixiv", "user", "123\n456"),
                UrlBuilderError::SingleLineTarget,
            ),
            (("pixiv", "user", "abc"), UrlBuilderError::PixivUserId),
            (("pixiv", "user", "0"), UrlBuilderError::PixivUserId),
            (
                ("danbooru", "post", "abc"),
                UrlBuilderError::PositiveNumericId,
            ),
            (
                ("danbooru", "post", "000"),
                UrlBuilderError::PositiveNumericId,
            ),
            (
                ("reddit", "user", "bad name"),
                UrlBuilderError::SubredditOrUsername,
            ),
            (("twitter", "tweet", "artist:0"), UrlBuilderError::TweetId),
            (
                ("twitter", "user", "waytoolonghandle1"),
                UrlBuilderError::TwitterHandle,
            ),
            (
                ("flickr", "image", "artist:abc"),
                UrlBuilderError::FlickrImageId,
            ),
            (
                ("instagram", "tag", "two words"),
                UrlBuilderError::InstagramHashtag,
            ),
            (
                ("instagram", "post", "bad/code"),
                UrlBuilderError::InstagramPostCode,
            ),
            (
                ("instagram", "user", ".artist"),
                UrlBuilderError::InstagramUsername,
            ),
            (
                ("instagram", "user", "artist."),
                UrlBuilderError::InstagramUsername,
            ),
            (
                ("bluesky", "user", "artist"),
                UrlBuilderError::BlueskyHandle,
            ),
            (
                ("bluesky", "post", "artist.bsky.social"),
                UrlBuilderError::BlueskyPostId,
            ),
            (
                ("tumblr", "post", "artist:abc"),
                UrlBuilderError::TumblrPostId,
            ),
            (("tumblr", "user", "bad.name"), UrlBuilderError::TumblrBlog),
            (
                ("pinterest", "user", "bad name"),
                UrlBuilderError::PinterestUsername,
            ),
            (("imgur", "user", "me"), UrlBuilderError::ImgurUsername),
            (("imgur", "user", "ME"), UrlBuilderError::ImgurUsername),
            (
                ("artstation", "artwork", "ab-c"),
                UrlBuilderError::ArtStationArtworkCode,
            ),
            (
                ("artstation", "user", "bad name"),
                UrlBuilderError::ArtStationUsername,
            ),
            (
                ("patreon", "creator", "bad name"),
                UrlBuilderError::PatreonCreator,
            ),
            // collection is not covered by the generic numeric check, so
            // the patreon branch reports its own message.
            (("patreon", "collection", "0"), UrlBuilderError::PatreonId),
        ];
        for ((site, mode, target), expected) in cases {
            assert_eq!(
                build_recipe_url(site, mode, target),
                Err(expected),
                "{site}/{mode}/{target:?}"
            );
        }
        let long = "1".repeat(501);
        assert_eq!(
            build_recipe_url("pixiv", "user", &long),
            Err(UrlBuilderError::TargetTooLong)
        );
    }

    #[test]
    fn validate_url_shape_rejects_python_invalid_examples() {
        // From test_config_examples_and_links.py.
        for invalid in [
            "file:///tmp/photo",
            "https://user:password@example.com/photo",
            "https://x.com/artist\nhttps://x.com/other",
        ] {
            assert!(validate_url_shape(invalid).is_err(), "{invalid:?}");
            assert!(validate_supported_url(invalid, "", &HostStubFinder).is_err());
        }
        // From round13 prepared-link validation (extractor part stubbed).
        assert_eq!(
            validate_url_shape("not-a-link"),
            Err(UrlBuilderError::InvalidWebsiteUrl)
        );
        assert_eq!(
            validate_supported_url("https://example.invalid/unknown", "", &HostStubFinder),
            Err(UrlBuilderError::UnrecognizedUrl)
        );
        assert_eq!(
            validate_url_shape("  https://x.com/artist  "),
            Ok("https://x.com/artist".to_string())
        );
        assert_eq!(
            validate_url_shape("HTTPS://x.com/artist"),
            Ok("HTTPS://x.com/artist".to_string())
        );
        assert!(validate_url_shape("https://x.com:8080/a").is_ok());
        assert!(validate_url_shape("https://[2001:db8::1]:8080/a").is_ok());
        assert!(validate_url_shape("https://[fe80::1%25eth0]/a").is_ok());
        assert!(validate_url_shape("https://[v1.future]/a").is_ok());
        assert!(validate_url_shape("https://example.com:80:90/file.jpg").is_err());
        // Python rewraps its internal port error into the website message.
        for invalid in [
            "https://x.com:/a",
            "https://x.com:0/a",
            "https://x.com:abc/a",
            "https://x.com:99999/a",
            "https:///a",
            "https://:pass@x.com/a",
            "https://[example.com]/a",
            "https://[127.0.0.1]/a",
            "https://[::1]suffix/a",
            "https://example.com]/a",
            r"https://example.com\oops/a",
            "//x.com/a",
        ] {
            assert_eq!(
                validate_url_shape(invalid),
                Err(UrlBuilderError::InvalidWebsiteUrl),
                "{invalid:?}"
            );
        }
        let long = format!("https://x.com/{}", "a".repeat(4096));
        assert_eq!(
            validate_url_shape(&long),
            Err(UrlBuilderError::PasteWithoutSpaces)
        );
    }

    #[test]
    fn validate_rejects_control_characters() {
        // Port of round12 test_link_validator_rejects_control_characters.
        for suffix in ["\u{7f}", "\u{1}"] {
            let value = format!("https://imgur.com/abc12{suffix}");
            assert_eq!(
                validate_supported_url(&value, "", &HostStubFinder),
                Err(UrlBuilderError::PasteWithoutSpaces)
            );
        }
    }

    #[test]
    fn validate_supported_url_checks_expected_site() {
        let instagram_post = |url: &str| {
            if url == "https://www.instagram.com/p/ABC123xyz/" {
                Some(ExtractorMatch::new("instagram", "post"))
            } else {
                HostStubFinder.find(url)
            }
        };
        assert_eq!(
            validate_supported_url(
                "https://www.instagram.com/p/ABC123xyz/",
                "instagram",
                &instagram_post
            ),
            Ok((
                "https://www.instagram.com/p/ABC123xyz/".to_string(),
                "post".to_string(),
            ))
        );
        // Wrong website: message names the found category (twitter).
        let error = validate_supported_url("https://x.com/artist", "pixiv", &HostStubFinder);
        assert_eq!(
            error,
            Err(UrlBuilderError::WrongSite {
                found_category: "twitter".to_string(),
            })
        );
        assert_eq!(
            error.map_err(|e| e.to_string()),
            Err(
                "This URL belongs to twitter; choose that website or automatic detection"
                    .to_string()
            )
        );
        // Legacy aliases and basecategory matches, as in Python.
        let kemono = |_: &str| Some(ExtractorMatch::new("kemono", "user"));
        assert!(validate_supported_url("https://kemono.cr/x", "kemonoparty", &kemono).is_ok());
        let based = |_: &str| {
            Some(ExtractorMatch::with_basecategory(
                "twitter",
                "user",
                "something",
            ))
        };
        assert!(validate_supported_url("https://x.com/a", "something", &based).is_ok());
        let none = |_: &str| None;
        assert_eq!(
            validate_supported_url("https://x.com/a", "", &none),
            Err(UrlBuilderError::UnrecognizedUrl)
        );
    }

    #[test]
    fn build_site_url_requires_matching_extractor() {
        let wrong = |_: &str| Some(ExtractorMatch::new("pixiv", "artwork"));
        assert_eq!(
            build_site_url("twitter", "user", "artist", &wrong),
            Err(UrlBuilderError::NoMatchingExtractor)
        );
        let none = |_: &str| None;
        assert_eq!(
            build_site_url("twitter", "user", "artist", &none),
            Err(UrlBuilderError::NoMatchingExtractor)
        );
        let right = |_: &str| Some(ExtractorMatch::new("twitter", "media"));
        assert_eq!(
            build_site_url("twitter", "media", "artist", &right),
            Ok((
                "https://x.com/artist/media".to_string(),
                "media".to_string()
            ))
        );
        // Mode "url" delegates to validate_supported_url with the site.
        assert_eq!(
            build_site_url("pixiv", "url", "https://x.com/artist", &HostStubFinder),
            Err(UrlBuilderError::WrongSite {
                found_category: "twitter".to_string(),
            })
        );
        assert_eq!(
            build_recipe_url("", "url", "https://x.com/artist"),
            Ok("https://x.com/artist".to_string())
        );
        assert_eq!(
            build_recipe_url("", "url", "not-a-link"),
            Err(UrlBuilderError::InvalidWebsiteUrl)
        );
    }

    #[test]
    fn components_trims_and_validates() {
        assert_eq!(
            components(" service : user-id ", 2, false, false),
            Ok(vec!["service".to_string(), "user-id".to_string()])
        );
        assert_eq!(
            components("@artist:123", 2, true, false),
            Ok(vec!["@artist".to_string(), "123".to_string()])
        );
        assert_eq!(
            components("a.b:c.d:e", 3, false, true),
            Ok(vec!["a.b".to_string(), "c.d".to_string(), "e".to_string(),])
        );
        // Too few parts, empty part, and disallowed characters.
        assert_eq!(
            components("onlyfans:artist", 3, false, true),
            Err(UrlBuilderError::InvalidComponents { count: 3 })
        );
        assert_eq!(
            components("artist:", 2, false, false),
            Err(UrlBuilderError::InvalidComponents { count: 2 })
        );
        assert_eq!(
            components("a b:c", 2, false, false),
            Err(UrlBuilderError::InvalidComponents { count: 2 })
        );
        assert_eq!(
            components("@artist:123", 2, false, false),
            Err(UrlBuilderError::InvalidComponents { count: 2 })
        );
        // Extra colons land in the last component and fail its pattern.
        assert_eq!(
            components("a:b:c", 2, false, false),
            Err(UrlBuilderError::InvalidComponents { count: 2 })
        );
    }

    #[test]
    fn percent_encoding_matches_urllib() {
        assert_eq!(percent_encode("landscape sky", "", true), "landscape+sky");
        assert_eq!(
            percent_encode("landscape sky", "", false),
            "landscape%20sky"
        );
        assert_eq!(percent_encode("a/b?c=d&e", "", false), "a%2Fb%3Fc%3Dd%26e");
        assert_eq!(percent_encode("keep-_.~", "", false), "keep-_.~");
        assert_eq!(percent_encode("a@b", "-_~.@", false), "a@b");
        assert_eq!(percent_encode("a@b", "", false), "a%40b");
        assert_eq!(percent_encode("café", "", false), "caf%C3%A9");
    }

    #[test]
    fn error_messages_match_python_texts() {
        assert_eq!(
            UrlBuilderError::PasteWithoutSpaces.to_string(),
            "Paste one complete URL without spaces"
        );
        assert_eq!(
            UrlBuilderError::InvalidWebsiteUrl.to_string(),
            "Use a complete http:// or https:// website URL"
        );
        assert_eq!(
            UrlBuilderError::InvalidComponents { count: 3 }.to_string(),
            "Enter service:user-id:post-id"
        );
        assert_eq!(
            UrlBuilderError::InvalidComponents { count: 2 }.to_string(),
            "Enter name:id"
        );
        assert_eq!(
            UrlBuilderError::BlueskyHandle.to_string(),
            "Enter a full Bluesky handle (artist.bsky.social) or DID (did:plc:…)"
        );
        assert_eq!(
            UrlBuilderError::NoMatchingExtractor.to_string(),
            "The installed gallery-dl has no matching extractor for this URL"
        );
    }
}
