//! Small starter configs, with their purpose and source visible in the GUI.
//!
//! Port of `gallery_dl_app/config_examples.py`. The example JSON documents are
//! embedded at compile time with [`include_str!`] so a release does not need a
//! loose `assets` directory.

/// A starter configuration shown in the config builder.
///
/// `title` and `description` hold the English and Indonesian text, in that
/// order, matching the Python dataclass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigExample {
    /// Stable identifier, also the asset file name without `.json`.
    pub key: &'static str,
    /// `(English, Indonesian)` label.
    pub title: (&'static str, &'static str),
    /// `(English, Indonesian)` explanation.
    pub description: (&'static str, &'static str),
    /// Where the example was adapted from.
    pub source: &'static str,
    json: &'static str,
}

impl ConfigExample {
    /// Embedded JSON document for this example.
    pub fn json(&self) -> &'static str {
        self.json
    }

    /// Asset file name, e.g. `"booru-tags.json"`.
    pub fn asset_name(&self) -> String {
        format!("{}.json", self.key)
    }
}

/// Official gallery-dl example configuration shared by several starters.
pub const OFFICIAL_EXAMPLE: &str =
    "https://github.com/mikf/gallery-dl/blob/v1.32.23/docs/gallery-dl-example.conf";

/// All starter examples, in display order.
pub const EXAMPLES: &[ConfigExample] = &[
    ConfigExample {
        key: "pixiv-animation-archive",
        title: (
            "Pixiv: original animation frames in ZIP",
            "Pixiv: frame animasi asli di ZIP",
        ),
        description: (
            "Stores original Ugoira frames and animation.json in ZIP while retaining downloaded frames. Does not encode video or require FFmpeg. Requires your Pixiv login. Shared action options keep originals.",
            "Menyimpan frame Ugoira asli dan animation.json di ZIP sambil mempertahankan frame unduhan. Tidak mengonversi video atau memerlukan FFmpeg. Memerlukan login Pixiv. Opsi tindakan bersama mempertahankan file asli.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/6147",
        json: include_str!("../assets/config-examples/pixiv-animation-archive.json"),
    },
    ConfigExample {
        key: "instagram-selected-media",
        title: (
            "Instagram: posts, Reels and Highlights",
            "Instagram: postingan, Reels dan Sorotan",
        ),
        description: (
            "Profile links collect posts, Reels and Highlights with request pauses. Stories and tagged posts are excluded from profile traversal. Set up your own login; availability depends on the account. Direct story URLs still select stories.",
            "Tautan profil mengambil postingan, Reels dan Sorotan dengan jeda request. Story dan postingan bertanda tidak diambil lewat profil. Atur login sendiri; akses mengikuti akun. URL story langsung tetap memilih story.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/5586",
        json: include_str!("../assets/config-examples/instagram-selected-media.json"),
    },
    ConfigExample {
        key: "reddit-connected-media",
        title: (
            "Reddit: linked media in the post folder",
            "Reddit: media tertaut dalam folder postingan",
        ),
        description: (
            "Follows Imgur and Redgifs links from Reddit into the Reddit post folder. Child filenames retain the Reddit post ID. Direct Imgur/Redgifs downloads keep their own defaults. Configure Reddit login if required.",
            "Mengikuti tautan Imgur dan Redgifs dari Reddit ke folder postingan Reddit. Nama file anak menyertakan ID postingan Reddit. Unduhan Imgur/Redgifs langsung tetap memakai default sendiri. Atur login Reddit bila diperlukan.",
        ),
        source: "https://github.com/mikf/gallery-dl/issues/7721",
        json: include_str!("../assets/config-examples/reddit-connected-media.json"),
    },
    ConfigExample {
        key: "windows-short-paths",
        title: (
            "ArtStation: shorter Windows paths",
            "ArtStation: path Windows lebih pendek",
        ),
        description: (
            "Windows-compatible path handling, with ArtStation project titles limited to 60 characters and filenames based on project/asset IDs. Keeps separate assets distinct. Choose a short download root for long-path-sensitive programs.",
            "Penanganan path kompatibel Windows, judul proyek ArtStation dibatasi 60 karakter dan nama file berdasarkan ID proyek/aset. Aset berbeda tetap terpisah. Pilih folder utama pendek untuk program yang sensitif terhadap path panjang.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/5307",
        json: include_str!("../assets/config-examples/windows-short-paths.json"),
    },
    ConfigExample {
        key: "tumblr-original-posts",
        title: (
            "Tumblr: original photos and videos",
            "Tumblr: foto dan video postingan asli",
        ),
        description: (
            "Collects photo and video posts, includes inline media and skips reblogs/external websites. These rules also apply to Likes unless overridden for that page type. Video downloads may require yt-dlp depending on the source.",
            "Mengambil postingan foto/video beserta media inline, melewati reblog dan situs eksternal. Aturan ini juga berlaku pada Likes kecuali ditimpa untuk jenis halaman tersebut. Video dapat memerlukan yt-dlp sesuai sumber.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/tumblr-original-posts.json"),
    },
    ConfigExample {
        key: "manga-cbz-information",
        title: (
            "MangaDex: CBZ with information inside",
            "MangaDex: CBZ berisi informasi",
        ),
        description: (
            "Creates info.json at the start of each chapter and includes it with the images inside CBZ. Keeps original files. Edit extra archive files through After downloading.",
            "Membuat info.json saat setiap bab dimulai dan memasukkannya bersama gambar ke CBZ. File asli tetap ada. Edit file tambahan arsip melalui Setelah Mengunduh.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/2872",
        json: include_str!("../assets/config-examples/manga-cbz-information.json"),
    },
    ConfigExample {
        key: "pixiv-consistent-history",
        title: (
            "Pixiv: shared history for profile and search",
            "Pixiv: riwayat yang sama untuk profil dan pencarian",
        ),
        description: (
            "Uses one history file and the same archive ID for Pixiv artwork from profiles and searches, even in different folders. Choose a history location before downloading. Requires Pixiv login. Existing history records are not rewritten.",
            "Memakai satu file riwayat dan ID arsip yang sama untuk karya Pixiv dari profil dan pencarian, walau folder berbeda. Pilih lokasi riwayat sebelum mengunduh. Memerlukan login Pixiv. Catatan riwayat lama tidak ditulis ulang.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/7036",
        json: include_str!("../assets/config-examples/pixiv-consistent-history.json"),
    },
    ConfigExample {
        key: "metadata-per-site",
        title: (
            "Information files per website (JSON + post text)",
            "File informasi per situs (JSON + teks postingan)",
        ),
        description: (
            "Pixiv and Instagram get JSON; Twitter gets JSON and post text. Original downloads stay intact. Choose a folder and set up login if needed.",
            "Pixiv dan Instagram mendapat JSON; Twitter mendapat JSON dan teks postingan. Unduhan asli tetap utuh. Pilih folder dan atur login bila diperlukan.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/metadata-per-site.json"),
    },
    ConfigExample {
        key: "booru-tags",
        title: (
            "Tag text files for booru websites",
            "File tag teks untuk situs booru",
        ),
        description: (
            "Writes one tag per line beside each booru image. Restricted to Danbooru, e621, Safebooru and Rule34; other websites keep their usual behavior.",
            "Menulis satu tag per baris di samping gambar booru. Berlaku untuk Danbooru, e621, Safebooru dan Rule34; situs lain tetap memakai perilaku biasa.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/booru-tags.json"),
    },
    ConfigExample {
        key: "manga-cbz",
        title: (
            "MangaDex chapters as CBZ (keep originals)",
            "Bab MangaDex ke CBZ (file asli tetap ada)",
        ),
        description: (
            "Downloads English MangaDex chapters, then creates a CBZ for a comic reader. Downloaded chapter images are also kept.",
            "Mengunduh bab MangaDex berbahasa Inggris, lalu membuat CBZ untuk pembaca komik. Gambar bab yang diunduh tetap disimpan.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/manga-cbz.json"),
    },
    ConfigExample {
        key: "social-images",
        title: (
            "Social websites: images, history and request pauses",
            "Situs sosial: gambar, riwayat dan jeda permintaan",
        ),
        description: (
            "Instagram, Twitter and Bluesky: keep image files, use separate history files and pause between requests. GIF is included; videos are excluded by file extension. Pauses do not guarantee access or prevent rate limits.",
            "Instagram, Twitter dan Bluesky: simpan gambar, gunakan riwayat terpisah dan jeda antarpermintaan. GIF termasuk; video disaring lewat ekstensi. Jeda tidak menjamin akses atau mencegah pembatasan situs.",
        ),
        source: "https://gdl-org.github.io/docs/configuration.html#extractor-file-filter",
        json: include_str!("../assets/config-examples/social-images.json"),
    },
    ConfigExample {
        key: "pixiv-animation",
        title: (
            "Pixiv animations as MP4 (keep original frames)",
            "Animasi Pixiv ke MP4 (frame asli tetap ada)",
        ),
        description: (
            "Static artwork stays unchanged. Ugoira animations are converted to MP4 while keeping source files. Requires FFmpeg, plus your Pixiv login. Choose After downloading to change the format.",
            "Karya statis tetap seperti semula. Animasi Ugoira dikonversi ke MP4 dan file sumber tetap disimpan. Memerlukan FFmpeg dan login Pixiv. Pilih Setelah Mengunduh untuk mengganti format.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/6147",
        json: include_str!("../assets/config-examples/pixiv-animation.json"),
    },
    ConfigExample {
        key: "imgur-folders",
        title: (
            "Imgur: folders based on post text",
            "Imgur: folder berdasarkan teks postingan",
        ),
        description: (
            "An example of a condition: posts containing 'nature' go to Nature; the others go to Other. Uses only Imgur settings. Change the keyword/folders in the directory editor; fields differ between websites.",
            "Contoh kondisi: postingan berisi 'nature' masuk ke Nature; sisanya ke Other. Hanya mengubah Imgur. Ganti kata/folder di editor folder; field tiap situs bisa berbeda.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/4703",
        json: include_str!("../assets/config-examples/imgur-folders.json"),
    },
    ConfigExample {
        key: "separate-information",
        title: (
            "Danbooru: separate media and JSON folders",
            "Danbooru: folder media dan JSON terpisah",
        ),
        description: (
            "Media goes to images/danbooru, JSON to metadata/danbooru under the chosen download root. JSON uses tab indentation. Change the information location through After downloading.",
            "Media masuk ke images/danbooru, JSON ke metadata/danbooru di bawah folder utama unduhan. JSON memakai indentasi tab. Ubah lokasi informasi lewat Setelah Mengunduh.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/6094",
        json: include_str!("../assets/config-examples/separate-information.json"),
    },
    ConfigExample {
        key: "social-post-text",
        title: (
            "Twitter and Tumblr: post text in separate folders",
            "Twitter dan Tumblr: teks postingan di folder terpisah",
        ),
        description: (
            "Writes text once per post. Tumblr tries the fields used by different post types; Twitter uses content. No login data is included. Field availability and text-only posts depend on the website/extractor.",
            "Menulis teks sekali per postingan. Tumblr mencoba field dari beberapa jenis postingan; Twitter memakai content. Tidak menyertakan data login. Field dan postingan tanpa media mengikuti situs/extractor.",
        ),
        source: "https://github.com/mikf/gallery-dl/discussions/5628",
        json: include_str!("../assets/config-examples/social-post-text.json"),
    },
    ConfigExample {
        key: "path-restrict-unicode",
        title: (
            "Windows: keep forbidden path characters as Unicode",
            "Windows: karakter path terlarang diganti Unicode",
        ),
        description: (
            "Replaces characters Windows forbids in paths with look-alike Unicode glyphs instead of dropping them. Applies to every website. Review the map before downloading: some tools cannot handle these glyphs.",
            "Mengganti karakter yang dilarang Windows di path dengan glyph Unicode yang mirip, bukan membuangnya. Berlaku untuk semua situs. Periksa peta sebelum mengunduh: sebagian program tidak mendukung glyph ini.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/path-restrict-unicode.json"),
    },
    ConfigExample {
        key: "global-archive-wal",
        title: (
            "One download archive for all websites (WAL)",
            "Satu arsip unduhan untuk semua situs (WAL)",
        ),
        description: (
            "Keeps one SQLite archive for every site, with WAL and NORMAL pragmas for concurrent reads, plus two custom keywords for folder/filename templates. Change the archive path first; existing history is not migrated.",
            "Menyimpan satu arsip SQLite untuk semua situs, dengan pragma WAL dan NORMAL untuk pembacaan bersamaan, plus dua keyword kustom untuk template folder/nama file. Ganti path arsip dulu; riwayat lama tidak dimigrasikan.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/global-archive-wal.json"),
    },
    ConfigExample {
        key: "ytdl-yt-dlp",
        title: (
            "Unsupported links through yt-dlp",
            "Tautan tak didukung lewat yt-dlp",
        ),
        description: (
            "Enables the ytdl extractor for URLs gallery-dl does not support and uses yt-dlp for extraction and download. Requires yt-dlp on PATH; supported gallery-dl sites are unaffected.",
            "Mengaktifkan extractor ytdl untuk URL yang tidak didukung gallery-dl dan memakai yt-dlp untuk ekstraksi dan unduhan. Memerlukan yt-dlp di PATH; situs yang didukung gallery-dl tidak terpengaruh.",
        ),
        source: OFFICIAL_EXAMPLE,
        json: include_str!("../assets/config-examples/ytdl-yt-dlp.json"),
    },
    ConfigExample {
        key: "polite-retries",
        title: (
            "Polite retries and rate-limit pauses",
            "Retry sopan dan jeda saat dibatasi",
        ),
        description: (
            "Uses exponential backoff between retries, a longer pause on HTTP 429, and stops a site after five consecutive skips. Also sets request pauses and a download timeout. Tune the values for the sites you use; pause instead of hammering a rate-limited site.",
            "Memakai backoff eksponensial antar retry, jeda lebih lama saat HTTP 429, dan menghentikan situs setelah lima skip berturut-turut. Juga mengatur jeda permintaan dan timeout unduhan. Sesuaikan nilai dengan situs yang dipakai; berhenti dulu daripada terus menekan situs yang membatasi.",
        ),
        source: "https://gdl-org.github.io/docs/configuration.html",
        json: include_str!("../assets/config-examples/polite-retries.json"),
    },
    ConfigExample {
        key: "follow-post-links",
        title: (
            "Follow links inside posts",
            "Ikuti tautan di dalam postingan",
        ),
        description: (
            "Follows URLs found in post text and hands them to child extractors, so links inside a post are downloaded too. Several metadata fields are tried; unsupported links are ignored.",
            "Mengikuti URL yang ada di teks postingan dan meneruskannya ke extractor anak, jadi tautan di dalam postingan ikut diunduh. Beberapa field metadata dicoba; tautan tak didukung diabaikan.",
        ),
        source: "https://gdl-org.github.io/docs/configuration.html",
        json: include_str!("../assets/config-examples/follow-post-links.json"),
    },
    ConfigExample {
        key: "clean-filenames",
        title: ("Clean Windows-safe file names", "Nama file aman Windows"),
        description: (
            "Trims trailing dots/spaces from path segments, substitutes reserved Windows names, and normalizes common extensions. Review the substitutions before downloading: a key replaces a whole generated segment name.",
            "Memangkas titik/spasi di akhir segmen path, mengganti nama khusus Windows, dan menormalkan ekstensi umum. Periksa substitusi sebelum mengunduh: sebuah key menggantikan seluruh nama segmen yang dihasilkan.",
        ),
        source: "https://gdl-org.github.io/docs/configuration.html",
        json: include_str!("../assets/config-examples/clean-filenames.json"),
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn example(key: &str) -> &'static ConfigExample {
        EXAMPLES
            .iter()
            .find(|example| example.key == key)
            .expect("example key must exist")
    }

    #[test]
    fn every_example_embeds_a_valid_json_object() {
        for example in EXAMPLES {
            let parsed: Value =
                serde_json::from_str(example.json()).expect("embedded example must be valid JSON");
            assert!(parsed.is_object(), "{} must be a JSON object", example.key);
            assert_eq!(example.asset_name(), format!("{}.json", example.key));
        }
    }

    #[test]
    fn example_keys_cover_every_asset_and_are_unique() {
        let mut keys: Vec<&str> = EXAMPLES.iter().map(|example| example.key).collect();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count, "example keys must be unique");
        assert_eq!(
            keys,
            [
                "booru-tags",
                "clean-filenames",
                "follow-post-links",
                "global-archive-wal",
                "imgur-folders",
                "instagram-selected-media",
                "manga-cbz",
                "manga-cbz-information",
                "metadata-per-site",
                "path-restrict-unicode",
                "pixiv-animation",
                "pixiv-animation-archive",
                "pixiv-consistent-history",
                "polite-retries",
                "reddit-connected-media",
                "separate-information",
                "social-images",
                "social-post-text",
                "tumblr-original-posts",
                "windows-short-paths",
                "ytdl-yt-dlp",
            ]
        );
    }

    #[test]
    fn metadata_is_present_in_both_languages() {
        for example in EXAMPLES {
            assert!(!example.title.0.is_empty());
            assert!(!example.title.1.is_empty());
            assert!(!example.description.0.is_empty());
            assert!(!example.description.1.is_empty());
            assert!(example.source.starts_with("https://"));
        }
    }

    #[test]
    fn official_example_source_is_shared_by_the_adapted_starters() {
        assert_eq!(
            OFFICIAL_EXAMPLE,
            "https://github.com/mikf/gallery-dl/blob/v1.32.23/docs/gallery-dl-example.conf"
        );
        let official: Vec<&str> = EXAMPLES
            .iter()
            .filter(|example| example.source == OFFICIAL_EXAMPLE)
            .map(|example| example.key)
            .collect();
        assert_eq!(
            official,
            [
                "tumblr-original-posts",
                "metadata-per-site",
                "booru-tags",
                "manga-cbz",
                "path-restrict-unicode",
                "global-archive-wal",
                "ytdl-yt-dlp",
            ]
        );
    }

    #[test]
    fn embedded_documents_keep_their_intended_settings() {
        let booru: Value = serde_json::from_str(example("booru-tags").json())
            .expect("booru-tags must be valid JSON");
        assert_eq!(
            booru["extractor"]["postprocessors"][0]["whitelist"],
            serde_json::json!(["danbooru", "e621", "safebooru", "rule34"])
        );

        let imgur: Value = serde_json::from_str(example("imgur-folders").json())
            .expect("imgur-folders must be valid JSON");
        assert_eq!(
            imgur["extractor"]["imgur"]["directory"][""],
            serde_json::json!(["imgur", "Other"])
        );

        let social: Value = serde_json::from_str(example("social-images").json())
            .expect("social-images must be valid JSON");
        assert_eq!(
            social["extractor"]["instagram"]["sleep-request"],
            serde_json::json!([6.0, 12.0])
        );
    }
}
