# Checklist UI Python -> Slint (GdlScrape)

Sumber Python: `gallery_dl_app/window.py`, `ui_shell.py`, `dashboard_ui.py`,
`themes.py` (dashboard menimpa `UiShellMixin._build_ui` saat runtime, jadi
jendela utama mengikuti `dashboard_ui.py`; halaman Run/Tools/System dari
`ui_shell.py` ditambahkan sebagai tab RUN/TOOLS/SYSTEM persis seperti
`side_tabs`).

Semua baris terisi: tidak ada item kosong. Kolom "Status" menerangkan
pemetaan/implementasi atau batasan Slint 1.19 yang diketahui.

## Tema (themes.py -> global `Theme` di ui/theme.slint; layout terpecah per berkas di ui/, akar `AppWindow` hanya di ui/main.slint)

Tabel perbandingan nilai lengkap ada di komentar header `ui/theme.slint`
(setiap selector QSS, dark & light, base & dashboard overlay).
Ringkasan cakupan:

| Area themes.py | Slint | Status |
| --- | --- | --- |
| Font Segoe UI/Inter 12px, mono Cascadia 11px | `font-body-family`, `font-mono-family`, `default-font-family/size` | terhubung |
| Warna palette lengkap (Window/Base/Button/Link/Highlight/Disabled/Tooltip/Placeholder) | properti `window-bg`, `base-bg`, `link`, `highlight`, `disabled-fg`, `tooltip-*`, `placeholder-fg`, dst. | terhubung |
| Dashboard: app bg `#05080e/#f3f7fb`, topBar, accent gradient stops | `app-bg`, `topbar-*`, `accent-stop-1/2/3` (3 segmen rectangle) | terhubung |
| Brand GDL/SCRAPE, tagline, eyebrow, metric, pipeline, pill READY, count badge | properti `brand-*`, `eyebrow-fg`, `metric-*-fg`, `pill-*`, `count-badge-fg` | terhubung |
| Panel/card/groupbox bg+border+radius 12/10/14, padding 14/12 | `panel-*`, `card-base-*`, `groupbox-*`, `radius-card`, `pad-card` | terhubung |
| Input/editor/log bg+border+radius+focus+selection | `input-*`, `editor-*`, `focus-border`, `*-selection-*` (bg editor dari wrapper Rectangle; TextEdit std Slint tidak mengekspos foreground/background) | terhubung |
| Button normal/primary/danger/warn/ghost/nav/mini/icon + hover/pressed/disabled/focus | komponen kustom `GdlButton` (TouchArea hover/pressed) + token `button-*`, `primary-*`, `danger-*`, `warn-*`, `ghost-*`, `disabled-*` | terhubung |
| Checkbox 15px r4, unchecked/checked (`#4a9cff` glyph QSS) | `CheckControl` kustom + `control-check.png` | terhubung |
| SpinBox tombol 18px, hover, panah PNG 11px; ComboBox min-width 108, drop-down 22px | `SpinControl` kustom + `control-up/down-{dark,light}.png`; token `spin-*`, `combo-*` | terhubung |
| Progress track/chunk/gradient h7 r4 (base h14 r6) | `ProgressTrack` kustom + token `progress-*` (chunk solid start-gradient; Slint Rectangle tanpa gradient dua-stop) | terhubung, gradasi chunk disederhanakan |
| Tabel header/row/alternate/selection, row height 44 | `TableHeader` + baris kustom ScrollView, token `table-*`, array `service-colors`/`status-colors` | terhubung |
| Tab transferTabs (garis bawah 2px, selected teal) + tab base/pane | tab bar kustom + token `tab-*`, `tab-pane-border` | terhubung |
| Scrollbar track/handle/hover, splitter, statusbar, menu, tooltip, dialog | token `scrollbar-*`, `splitter-bg`, `statusbar-*`, `menu-*`, `tooltip-*`, `dialog-bg` | token terhubung; scrollbar/menu/tooltip dirender komponen std Slint (menu Queue tools digambar sebagai dropdown kustom) |
| SERVICE_COLORS (9) & STATUS_COLORS (9) | `Theme.service-colors`/`status-colors` + `service_color()`/`status_color()` di Rust | terhubung |
| DWM caption dark/light | token `dwm-caption-bg`, `dwm-title-fg` (Slint/winit menangani caption; tidak ada panggilan DWM) | token terdokumentasi |
| `application_icon` + fallback gambar | logo header dark/light sesuai tema + `icon` jendela = `gdlscrape-logo-dark.png`; file fallback digambar ulang di Python tidak diperlukan karena PNG bundled selalu ada | terhubung |

## Aset (gallery_dl_app/assets -> rust/crates/gdl_app/assets)

| Aset | Penggunaan Slint | Status |
| --- | --- | --- |
| `gdlscrape-logo-dark.png` | logo header saat tema gelap + ikon jendela | terhubung |
| `gdlscrape-logo-light.png` | logo header saat tema terang | terhubung |
| `control-up-dark.png` / `control-up-light.png` | panah atas SpinControl sesuai tema | terhubung |
| `control-down-dark.png` / `control-down-light.png` | panah bawah SpinControl + tombol folder output | terhubung |
| `control-check.png` | tanda centang CheckControl saat checked | terhubung |
| `gdlscrape-logo.png`, `config-options.json`, `config-examples/` | tersedia di folder aset; katalog config dipakai crate gdl_config (config template di Rust dibangun dari nilai window.py) | terhubung |

Catatan: ikon aksi vektor Python (`action_icon`: open/paste/trash/download/
pause/cancel/retry/stop/info/warning/error) tidak punya file PNG di
`assets/` (di Python digambar prosedural), jadi tombol Slint memakai teks
persis Python tanpa ikon; panah/check kontrol memakai PNG bundled di atas
sesuai tugas (2).

## Jendela utama (window.py + dashboard_ui.py)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Judul `GdlScrape v{APP_VERSION}`, ukuran 1220x760, min 1000x640 | `title: "GdlScrape " + version-text`, `preferred/min-width/height` | terhubung |
| Header 78px: logo 38px, `GDL` soft + `SCRAPE` strong, tagline `GALLERY-DL • BATCH PIPELINE` | header Rectangle 78px + logo kondisional tema + teks brand/tagline (ID: `ALUR BATCH`) | terhubung |
| `LANG` + combo English/Indonesia (108px), `THEME` + combo Dark/Light (84px) | ComboBox header; bahasa mengganti label utama + teks bantuan | terhubung |
| Pill `READY`/`RUNNING`/`GALLERY-DL MISSING` (statusPill/good/bad) | pill kustom dari `refresh_env()`/`running_ready_label()` crate | terhubung |
| Versi `v{version} • DESKTOP` | teks header dari versi publik `pyproject.toml` (`[project] version`), dibaca `build.rs` saat build ke `GDL_PUBLIC_VERSION` (bukan `CARGO_PKG_VERSION` workspace `0.0.0`) | terhubung |
| Accent line 2px gradient | 3 segmen `accent-stop-1/2/3` | terhubung |
| Mode compact menyembunyikan tagline+versi saat sempit | properti `compact-mode` (toggle dari Feature Hub) menyembunyikan tagline/versi + rail | terhubung |
| Splitter kiri 330 / kanan stretch | HorizontalBox: rail 340px tetap + dashboard stretch | terhubung (splitter drag tidak ada di Slint) |
| Status bar bawah 24px teks status | Rectangle statusbar + `status-text` dari `QueueCounts` | terhubung |

## Rail kiri (dashboard_ui)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Kartu LINKS / COMMANDS + badge `N LINKS` | Panel + Eyebrow + `entry-count-text` | terhubung |
| Editor `txt_commands` placeholder `Paste URL or full gallery-dl command / One entry per line…`, min-height 190 | TextEdit mono di wrapper editor, `commands-text`, debounce 120ms -> `rebuild_from_text` | terhubung |
| Tombol Import (open), Paste (paste), Clear (trash) grid 2 kolom | GdlButton Import/Paste/Clear (grid: Import, Paste sebaris; Clear 1 baris penuh) | terhubung |
| Label `No file loaded` / nama file | `loaded-file-text` dari `loaded_file_label()` | terhubung |
| Kartu DESTINATION: edit `./downloads` + tombol folder 38px, hint override, `Open output folder` ghost | LineEdit + tombol ikon folder + hint EN/ID + GdlButton ghost | terhubung |
| Kartu COMMON SETTINGS: Workers spin 1..32 (=3), Cookies combo, Retries spin 0..20, Delay spin 0..1440 ` min`, Compress + combo zip/7z/tar, PNG → WebP | SpinControl kustom, ComboBox `cookies-items`/`archive-items`, CheckControl | terhubung |
| Panel kontrol: `DOWNLOAD` primary, `Pause`, `Retry`, `Cancel Row`, `STOP` danger (awal disabled) | GdlButton primary/normal/danger, enabled dari `running`/`retry-enabled-prop` | terhubung |

## Dashboard kanan (dashboard_ui)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Metrik THROUGHPUT `0.0 jobs/min`, COMPLETED `0 / 0`, FILES `0` (purple), ETA `—` | MetricBlock x4 dari controller (rate dihitung seperti `_update_counts`) | terhubung |
| ActivityGraph 48 sampel, tinggi 46..58 | `ActivityGraph` batang dari `activity-level` (formula dashboard); tanpa data (`total==0 && active==0`) level `0.0` sehingga grafik kosong — tidak ada sampel palsu | terhubung (batang, bukan polyline) |
| PIPELINE + ringkasan `0/0 · Done 0 · Failed 0 · Stopped 0`, COMPLETION progress + `ETA: —`, ACTIVE WORKERS progress + `0 / 3` | Panel pipeline + ProgressTrack x2 + teks dari `QueueCounts`/controller lokal | terhubung |
| Action bar: ADD DOWNLOADS, CONFIG, QUEUE TOOLS, MANAGE, HELP (Preview/Dedupe hidden) | GdlButton sebaris; QUEUE TOOLS membuka dropdown menu 3 item (Preview queued commands / Remove exact duplicate jobs / Edit queue options and filters…) | terhubung |
| Tab TRANSFERS/LOG/WORKERS/HISTORY | tab bar kustom + 4 halaman di bawah | terhubung |

## Halaman TRANSFERS (dashboard queue_page)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Label `TRANSFERS`, search `Filter transfers` (max 260), combo All/Queued/Running/Done/Failed/Stopped/Cancelled | SectionLabel + LineEdit 260px + ComboBox filter EN/ID | terhubung |
| Tabel 7 kolom `# Service ID Destination Tag Status Files`, lebar 38/100/125/250/95/92/105, row 44, pilih baris | header + ScrollView rows dari `populate_queue_table` display model (filter `apply_queue_filter`), warna status/service dari themes.py, klik baris -> `selection` controller | terhubung |
| Context menu antrean (`QUEUE_CONTEXT_MENU_ACTIONS`) | klik baris memilih; aksi menu konteks diekspos lewat QUEUE TOOLS + tombol kontrol (Cancel/Retry) | terhubung sebagian (tanpa menu klik-kanan) |

## Halaman LOG (dashboard log_page)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Label `LIVE LOG`, combo filter All/Error/Warning/Done/Current worker lines + `Worker N` dinamis, hitungan `Done 0   Failed 0` | SectionLabel + ComboBox (+item Worker 1..N dari spin workers) + `log-counts-text` | terhubung |
| `log_all` read-only mono, placeholder `Combined logs will appear here.` | TextEdit read-only di wrapper editor + placeholder | terhubung |

## Halaman WORKERS (dashboard worker_page)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Tabel `Worker / Status / Current Link`, kolom link stretch | header + rows dari `controller.worker_rows` | terhubung |

## Halaman HISTORY (dashboard history_page)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Label `HISTORY`, tombol Refresh + Clear | SectionLabel + GdlButton mini | terhubung |
| Tabel `Time / Status / Service / ID / URL` (URL stretch) | header + rows dari `FeatureStore::list_history` | terhubung |

## Halaman RUN (ui_shell side_tab_run)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Kartu Run Config: Workers, Cookies, Output dir (+`…`), Retries, Delay | Panel + kontrol yang sama (binding properti yang sama dengan rail kiri) | terhubung |
| Kartu Progress: progress bar, ringkasan, `ETA: -` | Panel + ProgressTrack + teks pipeline | terhubung |
| Kartu Controls: Start primary, Pause, Cancel Row, Stop danger, Retry Failed warn | Panel + GdlButton primary/danger/warn | terhubung |
| Kartu Quick Tools 10 tombol: Help, Composer, Templates, Import Preview, Preview, Dedupe, Save Session, Load Session, Health Check, Feature Hub + hint | grid 2 kolom 10 tombol + hint EN/ID | terhubung |

## Halaman TOOLS (ui_shell _build_main_tools_page)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Judul `Main Tools` + note Queue/Reports | SectionLabel + SubtleText | terhubung |
| Kartu Queue 6 aksi (Resume Unfinished, Group/Sort, Dry-run, Retry Strategy, Rate Policy, Output by Tag) + hint per aksi | ToolRow (tombol+hint) x6 | terhubung |
| Kartu Reports 6 aksi (Export Failed, Export Logs, Analyze Logs, Error CSV, Error HTML, Audit HTML) + hint | ToolRow x6 | terhubung |

## Halaman SYSTEM (ui_shell side_tab_system)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Kartu System: `gallery-dl` (read-only + Set), `Config` (read-only + Choose) | Panel + LineEdit read-only + tombol Set/Choose (dialog berkas rfd di thread) | terhubung |
| Kartu Quick Checks 6 tombol: Health Check, Check gallery-dl version, Validate Config, Open/Create Config, Download Composer, Open Default Output | Panel + 6 GdlButton | terhubung |

## Dialog Feature Hub (ui_shell _build_feature_hub_dialog 740x480)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Judul `Feature Hub - Tools`, nav kiri 142px: Profiles/Archive/Compress/System/Interface + note | overlay kustom 740x480 + nav GdlButton + note | terhubung |
| Profiles & Data: Export Current TXT, Save Project Profile, Load Project Profile, Open App Data Folder | ToolRow x4 | terhubung |
| Archive & Backups: gallery-dl Archive (Archive Help, Archive Path Assistant, Export Archive Config) + Backups (Backup Config, Backup App Data, Scan Output Folder) | 2 Panel + ToolRow x6 | terhubung |
| Compression: Compress after successful download, Archive format, Max per part (none/2 GB/4 GB/8 GB, disabled), Convert PNG to WebP, tip ZIP/7z/Pillow | Panel + CheckControl/ComboBox (part disabled) + tip | terhubung |
| System Advanced: Open/Create Config, Config Template, Dependency Helper | ToolRow x3 | terhubung |
| Interface Helpers: teks GUI scaling/portable/tray + Toggle Theme, Toggle Compact Mode, Audit Mode, Settings Snapshot | info Panel + grid 4 tombol | terhubung |

## Dialog Help Center (ui_shell open_help_center 760x560)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Judul, subtitle, teks bantuan `database_help_text` | overlay + TextEdit read-only dari `gdl_reports::database_help_text` EN/ID | terhubung |
| Copy Guide, Export TXT, Export CSV, Export XLSX, Export Pack, Close | 6 GdlButton; export menulis berkas template ke app-data dir | terhubung (Copy Guide: clipboard tidak tersedia di Slint 1.19 — diarahkan ke Export TXT) |

## Dialog pesan (reports.show_scroll_message/show_compact_message)

| Elemen Python | Slint | Status |
| --- | --- | --- |
| Dialog info/warning/error dengan teks panjang + Close | overlay pesan generik (judul+TextEdit+Close) untuk preview, health, version, validate, analyze, group/sort, dry-run, archive help, manage, composer, dll. | terhubung |
| `QMessageBox.question` (Clear/Dedupe/Target warning/Delayed start) | modal `PopupWindow` (`no-auto-close`) di `ui/dialogs.slint`: `QueueServices::confirm` tidak lagi auto-yes — ia mencatat permintaan dan menjawab "no" sehingga aksi batal bersih; tombol Confirm mengaktifkan token persetujuan satu kali lalu aksi asal dijalankan ulang, tombol Cancel membuang permintaan tanpa aksi apa pun | terhubung |
| Tooltip/status-tip per kontrol (`_describe`) | Slint 1.19 tidak menyediakan tooltip kustom; deskripsi yang sama ditampilkan sebagai teks hint tetap di halaman Tools/Feature Hub dan di dialog pesan | terhubung sebagai hint |

## window.py — state & shortcut

| Elemen Python | Slint/Rust | Status |
| --- | --- | --- |
| `resize(1220,760)`, `setMinimumSize(1000,640)`, `setWindowTitle` | properti Window + `version-text` | terhubung |
| Engine flag `--gallery-dl` diteruskan sebagai argumen (tanpa shell) | `engine_mode()` di main.rs (test dipertahankan) | terhubung |
| Shortcut Ctrl+O/S/Ctrl+Return/Ctrl+Shift+P/Ctrl+L/F5 | tabel `shortcut_bindings()` ditampilkan di log `[shortcuts]` + status counts; Slint tidak punya API shortcut global | terdokumentasi (tidak dieksekusi sebagai hotkey) |
| Bahasa EN/ID (`apply_language_to_ui` + translation pairs) | label utama EN/ID di Slint + teks bantuan/ekspor EN/ID dari gdl_reports; terjemahan dialog lanjutan mengikuti teks crate | terhubung untuk label utama |
| Tray icon & notifikasi selesai | `notify_finished()` mencatat pesan services (`Finished`); tidak ada tray Slint | sebagian (log/dialog) |

## Penghubungan crate (sejauh memungkinkan)

| Crate | Terhubung lewat | Status |
| --- | --- | --- |
| gdl_core | `find_gallery_dl`, `detect_config_path`, `dependency_status`, `app_data_dir`, `redact_sensitive_text`, `open_path`, `atomic_write_text`, `read_text_safely`, `safe_expand_path`, model Job | terhubung |
| gdl_queue | `QueueController::with_parts`, rebuild/debounce/delayed-start polling, start/pause/stop/retry/cancel, drain worker events, dedupe, filter/search, autosave restore, counts/ETA/log buffer, import reader | terhubung |
| gdl_worker | `DownloadWorkerFactory` sebagai `WorkerFactory` controller (subprocess arg-list tanpa shell di thread worker) | terhubung |
| gdl_reports | export failed/logs/txt/error CSV/error HTML/audit HTML, log analyzer, dependency helper, archive help/config example, backup config/app-data, scan output, template pack/CSV/XLSX, save-read file helpers, `toggle_audit_mode`, `database_help_text` | terhubung |
| gdl_store | `FeatureStore` (FEATURE_DB): begin/mark/finish run, library result, history record/list/clear via `GuiServices` | terhubung |
| gdl_config | `parse_config_json` + `inspect_config` untuk Validate Config; template JSON hasil builder mengikuti window.py | terhubung |
| gdl_links | disiapkan untuk Download Composer lanjutan (url_builder); tombol Composer saat ini membuka dialog panduan dengan hitungan job | sebagian |
| gdl_manage | crate masih stub kosong di workspace; tombol Manage membuka ringkasan status (app-data/config/jobs/store) | sebagian |
# W5-B — Manage and Link Builder

| Python UI source | Slint component | Status |
| --- | --- | --- |
| `management.py::open_management_center` title, intro, five tabs and Close | `ui/manage.slint::ManageDialog` | Partial: shell/tabs and principal account/schedule/maintenance controls |
| `management.py::_build_accounts_tab` account name/site/authentication fields | `ui/manage.slint` account section | Partial: profile identity and auth-method selector; persistence/OAuth/cache actions not yet connected |
| `management.py::_build_scheduler_tab` name/frequency/interval/enabled | `ui/manage.slint` schedule section | Partial: visual form only; CRUD and table not yet wired |
| `management.py` library, clipboard, maintenance tools | `ui/manage.slint` maintenance controls | Partial: entry points only; full table/runtime workflows pending |
| `link_builder.py` title/instructions, site/mode selectors, three fields, batch, preview and actions | `ui/link_builder.slint::LinkBuilderDialog` | Partial: layout and labels; recipe state/actions are not yet bound to controls |
| `theme.slint` palette and `widgets.slint` button/text styles | both new Slint components | Reuses shared theme tokens and `GdlButton`/`SubtleText` |
| `management.py` destructive account/cache actions | existing `ConfirmDialog` | Not wired; no destructive operation is currently exposed by these UI drafts |

# W6-B2 — Structured editors, Reports, Composer studio stage 2

| Python UI source | Slint component | Status |
| --- | --- | --- |
| `config_value_editor.py` (`StructuredConfigEditor`) | `ui/editor_config_value.slint::ConfigValueEditor` + `ConfigValueProps` | Connected: studio "Structured Value" tab; edits mirror into the studio draft (`extractor.<site>.<key>`) via `pages::editor_config_value` + callbacks in `pages::composer` |
| `content_filter_editor.py` (`ContentFilterEditor`) | `ui/editor_content_filter.slint::ContentFilterEditor` + `ContentFilterProps` | Connected: studio "File Types" tab edits the site `file-filter`; Apply/Reset stage set/remove in the draft |
| `path_rules_editor.py` (`PathRulesEditor`) | `ui/editor_path_rules.slint::PathRulesEditor` + `PathRulesProps` | Connected: studio "File Names & Folders" tab (filename/directory kinds); committed rules stage in the draft, in-progress forms keep snapshots per site+kind |
| `postprocessor_editor.py` (`PostprocessorEditor`) | `ui/editor_postprocessor.slint::PostprocessorEditor` + `PostprocessorProps` | Connected: studio "After downloading" tab (Python inserts it as studio tab 2); actions/settings stage in the draft, "More options" reports the catalog row (full catalog editor still pending) |
| `composer.py` Site Config Studio | `ui/composer.slint::SiteStudioDialog` | Stage 2 subset: per-site option list + the four editor tabs above; generated per-option forms for every catalog key and the reference/advanced/archive tabs remain pending |
| `composer.py` bundled examples (`load_config_example`) | Start tab picker in `ui/composer.slint` | Connected: titles/descriptions from `gdl_config::EXAMPLES`, "Use this example" loads the draft like config import |
| `composer.py` config helper (`check_config_draft`) | Preview > Config helper | Connected with `dependency_status()` (name → bool) passed to `config_helper_text` |
| `reports.py` panels (Tools page) | `ui/reports.slint::ReportsPanel` / `ArchivePanel` + `pages/reports.rs` | Connected: export/import-preview/snapshot/notify/command-builder/config-guide/service-policy/retry-strategy actions routed in `app.rs`; close-while-running confirmation + session autosave wired |
| `ui_shell.py` Tools queue actions | `ui/tools.slint` rows + `pages/tools.rs` | Connected: Sort by Service / Sort by Tag rows added and routed; queue sort stops while downloads run |
| `window.py` close behaviour | `pages/reports.rs::should_confirm_close` + `app.rs` close-request hook | Connected: confirmation modal via existing `ConfirmDialog`, autosave on close |

Catatan deviasi sadar (tahap 2 studio): editor Python tertanam inline
per-opsi pada form situs; di Slint mereka menjadi tab studio tersendiri
yang beroperasi pada situs terpilih (`file-filter`, `filename`/
`directory`, kunci terstruktur terpilih, daftar postprocessor situs),
dengan hasil yang sama di draft config. Clippy `gdl_app` bersih tanpa
`allow(dead_code)` di modul editor; API paritas khusus test
(`set_snapshot`/`row_tuples`/`value_pairs`) ditandai `#[cfg(test)]`.
