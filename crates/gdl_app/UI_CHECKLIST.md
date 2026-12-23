# UI Checklist Python -> Slint (GdlScrape)

Python sources: `old/gallery_dl_app/window.py`, `ui_shell.py`, `dashboard_ui.py`,
`themes.py` (the dashboard overrides `UiShellMixin._build_ui` at runtime, so the
main window follows `dashboard_ui.py`; Run/Tools/System pages from `ui_shell.py`
are added as RUN/TOOLS/SYSTEM tabs exactly like `side_tabs`).

Every row is filled: there are no empty items. The "Status" column explains the
mapping/implementation or a known Slint 1.19 limitation.

## Theme (themes.py -> global `Theme` in ui/theme.slint; layout split per file under ui/, `AppWindow` root only in ui/main.slint)

The full value comparison table is in the header comment of `ui/theme.slint`
(each QSS selector, dark & light, base & dashboard overlay). Coverage summary:

| themes.py area | Slint | Status |
| --- | --- | --- |
| Segoe UI/Inter 12px, Cascadia Mono 11px | `font-body-family`, `font-mono-family`, `default-font-family/size` | connected |
| Full palette (Window/Base/Button/Link/Highlight/Disabled/Tooltip/Placeholder) | properties `window-bg`, `base-bg`, `link`, `highlight`, `disabled-fg`, `tooltip-*`, `placeholder-fg`, etc. | connected |
| Dashboard: app bg `#05080e/#f3f7fb`, topBar, accent gradient stops | `app-bg`, `topbar-*`, `accent-stop-1/2/3` (3 rectangle segments) | connected |
| GDL/SCRAPE brand, tagline, eyebrow, metric, pipeline, READY pill, count badge | properties `brand-*`, `eyebrow-fg`, `metric-*-fg`, `pill-*`, `count-badge-fg` | connected |
| Panel/card/groupbox bg+border+radius 12/10/14, padding 14/12 | `panel-*`, `card-base-*`, `groupbox-*`, `radius-card`, `pad-card` | connected |
| Input/editor/log bg+border+radius+focus+selection | `input-*`, `editor-*`, `focus-border`, `*-selection-*` (editor bg from a wrapper Rectangle; std Slint TextEdit does not expose foreground/background) | connected |
| Button normal/primary/danger/warn/ghost/nav/mini/icon + hover/pressed/disabled/focus | custom `GdlButton` component (TouchArea hover/pressed) + tokens `button-*`, `primary-*`, `danger-*`, `warn-*`, `ghost-*`, `disabled-*` | connected |
| Checkbox 15px r4, unchecked/checked (`#4a9cff` QSS glyph) | custom `CheckControl` + `control-check.png` | connected |
| SpinBox buttons 18px, hover, 11px PNG arrows; ComboBox min-width 108, drop-down 22px | custom `SpinControl` + `control-up/down-{dark,light}.png`; tokens `spin-*`, `combo-*` | connected |
| Progress track/chunk/gradient h7 r4 (base h14 r6) | custom `ProgressTrack` + tokens `progress-*` (chunk uses the gradient start colour; Slint Rectangle has no two-stop gradient) | connected, chunk gradient simplified |
| Table header/row/alternate/selection, row height 44 | `TableHeader` + custom ScrollView rows, tokens `table-*`, arrays `service-colors`/`status-colors` | connected |
| transferTabs tab (2px underline, selected teal) + tab base/pane | custom tab bar + tokens `tab-*`, `tab-pane-border` | connected |
| Scrollbar track/handle/hover, splitter, statusbar, menu, tooltip, dialog | tokens `scrollbar-*`, `splitter-bg`, `statusbar-*`, `menu-*`, `tooltip-*`, `dialog-bg` | tokens connected; scrollbar/menu/tooltip rendered by std Slint components (Queue tools menu drawn as a custom dropdown) |
| SERVICE_COLORS (9) & STATUS_COLORS (9) | `Theme.service-colors`/`status-colors` + `service_color()`/`status_color()` in Rust | connected |
| DWM caption dark/light | tokens `dwm-caption-bg`, `dwm-title-fg` (Slint/winit handles the caption; there are no DWM calls) | documented token |
| `application_icon` + image fallback | header logo dark/light per theme + window `icon` = `gdlscrape-logo-dark.png`; the Python fallback drawing is unnecessary because the bundled PNGs always exist | connected |

## Assets (gallery_dl_app/assets -> crates/gdl_app/assets)

| Asset | Slint usage | Status |
| --- | --- | --- |
| `gdlscrape-logo-dark.png` | header logo in the dark theme + window icon | connected |
| `gdlscrape-logo-light.png` | header logo in the light theme | connected |
| `control-up-dark.png` / `control-up-light.png` | SpinControl up arrow per theme | connected |
| `control-down-dark.png` / `control-down-light.png` | SpinControl down arrow + output folder button | connected |
| `control-check.png` | CheckControl check mark when checked | connected |
| `config-options.json`, `config-examples/` | available in `crates/gdl_config/assets/`; the config catalog is used by the gdl_config crate (the Rust config template is built from window.py values) | connected |

Note: Python's vector action icons (`action_icon`: open/paste/trash/download/
pause/cancel/retry/stop/info/warning/error) have no PNG files in
`assets/` (they are drawn procedurally in Python), so Slint buttons use
exactly Python's text without icons; arrow/check controls use the bundled PNGs
above per task (2).

## Main window (window.py + dashboard_ui.py)

| Python element | Slint | Status |
| --- | --- | --- |
| Title `GdlScrape v{APP_VERSION}`, size 1220x760, min 1000x640 | `title: "GdlScrape " + version-text`, `preferred/min-width/height` | connected |
| 78px header: 38px logo, soft `GDL` + strong `SCRAPE`, tagline `GALLERY-DL • BATCH PIPELINE` | header Rectangle 78px + theme-conditional logo + brand/tagline text (ID: `ALUR BATCH`) | connected |
| `LANG` + English/Indonesia combo (108px), `THEME` + Dark/Light combo (84px) | header ComboBoxes; language swaps the main labels + help text | connected |
| `READY`/`RUNNING`/`GALLERY-DL MISSING` pill (statusPill/good/bad) | custom pill from the `refresh_env()`/`running_ready_label()` crate | connected |
| Version `v{version} • DESKTOP` | header text from the workspace Cargo `CARGO_PKG_VERSION` | connected |
| 2px accent gradient line | 3 segments `accent-stop-1/2/3` | connected |
| Compact mode hides tagline+version when narrow | `compact-mode` property (toggled from Feature Hub) hides tagline/version + rail | connected |
| Splitter left 330 / right stretch | HorizontalBox: fixed 340px rail + stretching dashboard | connected (splitter drag is not available in Slint) |
| Bottom status bar 24px status text | statusbar Rectangle + `status-text` from `QueueCounts` | connected |

## Left rail (dashboard_ui)

| Python element | Slint | Status |
| --- | --- | --- |
| LINKS / COMMANDS card + `N LINKS` badge | Panel + Eyebrow + `entry-count-text` | connected |
| `txt_commands` editor, placeholder `Paste URL or full gallery-dl command / One entry per line…`, min-height 190 | mono TextEdit in an editor wrapper, `commands-text`, 120ms debounce -> `rebuild_from_text` | connected |
| Import (open), Paste (paste), Clear (trash) buttons, 2-column grid | GdlButton Import/Paste/Clear (grid: Import and Paste on one row; Clear on its own full row) | connected |
| `No file loaded` label / file name | `loaded-file-text` from `loaded_file_label()` | connected |
| DESTINATION card: edit `./downloads` + 38px folder button, override hint, `Open output folder` ghost | LineEdit + folder icon button + EN/ID hint + GdlButton ghost | connected |
| COMMON SETTINGS card: Workers spin 1..32 (=3), Cookies combo, Retries spin 0..20, Delay spin 0..1440 ` min`, Compress + zip/7z/tar combo, PNG → WebP | custom SpinControl, ComboBox `cookies-items`/`archive-items`, CheckControl | connected |
| Control panel: primary `DOWNLOAD`, `Pause`, `Retry`, `Cancel Row`, danger `STOP` (initially disabled) | GdlButton primary/normal/danger, enabled from `running`/`retry-enabled-prop` | connected |

## Right dashboard (dashboard_ui)

| Python element | Slint | Status |
| --- | --- | --- |
| THROUGHPUT `0.0 jobs/min`, COMPLETED `0 / 0`, FILES `0` (purple), ETA `—` metrics | MetricBlock x4 from the controller (rate computed like `_update_counts`) | connected |
| ActivityGraph 48 samples, height 46..58 | `ActivityGraph` bars from `activity-level` (dashboard formula); with no data (`total==0 && active==0`) the level is `0.0`, so the graph is empty — no fake samples | connected (bars, not a polyline) |
| PIPELINE + summary `0/0 · Done 0 · Failed 0 · Stopped 0`, COMPLETION progress + `ETA: —`, ACTIVE WORKERS progress + `0 / 3` | pipeline Panel + ProgressTrack x2 + text from `QueueCounts`/local controller | connected |
| Action bar: ADD DOWNLOADS, CONFIG, QUEUE TOOLS, MANAGE, HELP (Preview/Dedupe hidden) | one row of GdlButtons; QUEUE TOOLS opens a 3-item dropdown menu (Preview queued commands / Remove exact duplicate jobs / Edit queue options and filters…) | connected |
| TRANSFERS/LOG/WORKERS/HISTORY tabs | custom tab bar + 4 pages below | connected |

## TRANSFERS page (dashboard queue_page)

| Python element | Slint | Status |
| --- | --- | --- |
| `TRANSFERS` label, search `Filter transfers` (max 260), All/Queued/Running/Done/Failed/Stopped/Cancelled combo | SectionLabel + 260px LineEdit + EN/ID filter ComboBox | connected |
| 7-column table `# Service ID Destination Tag Status Files`, widths 38/100/125/250/95/92/105, row 44, row selection | header + ScrollView rows from the `populate_queue_table` display model (`apply_queue_filter`), status/service colours from themes.py; click, Ctrl+click, and Shift+click map visible rows to the controller `selection` | connected |
| Queue context menu (`QUEUE_CONTEXT_MENU_ACTIONS`) | clicking a row selects it; context-menu actions are exposed through QUEUE TOOLS + control buttons (Cancel/Retry) | partially connected (no right-click menu) |

## LOG page (dashboard log_page)

| Python element | Slint | Status |
| --- | --- | --- |
| `LIVE LOG` label, All/Error/Warning/Done/Current worker lines filter combo + dynamic `Worker N`, counts `Done 0   Failed 0` | SectionLabel + ComboBox (+ Worker 1..N items from the workers spin) + `log-counts-text` | connected |
| `log_all` read-only mono, placeholder `Combined logs will appear here.` | read-only TextEdit in an editor wrapper + placeholder | connected |

## WORKERS page (dashboard worker_page)

| Python element | Slint | Status |
| --- | --- | --- |
| `Worker / Status / Current Link` table, link column stretches | header + rows from `controller.worker_rows` | connected |

## HISTORY page (dashboard history_page)

| Python element | Slint | Status |
| --- | --- | --- |
| `HISTORY` label, Refresh + Clear buttons | SectionLabel + mini GdlButton | connected |
| `Time / Status / Service / ID / URL` table (URL stretches) | header + rows from `FeatureStore::list_history` | connected |

## RUN page (ui_shell side_tab_run)

| Python element | Slint | Status |
| --- | --- | --- |
| Run Config card: Workers, Cookies, Output dir (+`…`), Retries, Delay | Panel + the same controls (same property bindings as the left rail) | connected |
| Progress card: progress bar, summary, `ETA: -` | Panel + ProgressTrack + pipeline text | connected |
| Controls card: primary Start, Pause, Cancel Row, danger Stop, warn Retry Failed | Panel + GdlButton primary/danger/warn | connected |
| Quick Tools card with 10 buttons: Help, Composer, Templates, Import Preview, Preview, Dedupe, Save Session, Load Session, Health Check, Feature Hub + hint | 2-column grid of 10 buttons + EN/ID hint | connected |

## TOOLS page (ui_shell _build_main_tools_page)

| Python element | Slint | Status |
| --- | --- | --- |
| `Main Tools` title + Queue/Reports note | SectionLabel + SubtleText | connected |
| Queue card, 6 actions (Resume Unfinished, Group/Sort, Dry-run, Retry Strategy, Rate Policy, Output by Tag) + per-action hint | ToolRow (button+hint) x6 | connected |
| Reports card, 6 actions (Export Failed, Export Logs, Analyze Logs, Error CSV, Error HTML, Audit HTML) + hint | ToolRow x6 | connected |

## SYSTEM page (ui_shell side_tab_system)

| Python element | Slint | Status |
| --- | --- | --- |
| System card: `gallery-dl` (read-only + Set), `Config` (read-only + Choose) | Panel + read-only LineEdit + Set/Choose buttons (rfd file dialog on a thread) | connected |
| Quick Checks card, 6 buttons: Health Check, Check gallery-dl version, Validate Config, Open/Create Config, Download Composer, Open Default Output | Panel + 6 GdlButtons | connected |

## Feature Hub dialog (ui_shell _build_feature_hub_dialog 740x480)

| Python element | Slint | Status |
| --- | --- | --- |
| `Feature Hub - Tools` title, 142px left nav: Profiles/Archive/Compress/System/Interface + note | custom 740x480 overlay + GdlButton nav + note | connected |
| Profiles & Data: Export Current TXT, Save Project Profile, Load Project Profile, Open App Data Folder | ToolRow x4 | connected |
| Archive & Backups: gallery-dl Archive (Archive Help, Archive Path Assistant, Export Archive Config) + Backups (Backup Config, Backup App Data, Scan Output Folder) | 2 Panels + ToolRow x6 | connected |
| Compression: Compress after successful download, Archive format, Max per part (none/2 GB/4 GB/8 GB, disabled), Convert PNG to WebP, ZIP/7z/Pillow tip | Panel + CheckControl/ComboBox (part disabled) + tip | connected |
| System Advanced: Open/Create Config, Config Template, Dependency Helper | ToolRow x3 | connected |
| Interface Helpers: GUI scaling/portable/tray text + Toggle Theme, Toggle Compact Mode, Audit Mode, Settings Snapshot | info Panel + 4-button grid | connected |

## Help Center dialog (ui_shell open_help_center 760x560)

| Python element | Slint | Status |
| --- | --- | --- |
| Title, subtitle, `database_help_text` help text | overlay + read-only TextEdit from `gdl_reports::database_help_text` EN/ID | connected |
| Copy Guide, Export TXT, Export CSV, Export XLSX, Export Pack, Close | 6 GdlButtons; export writes template files to the app-data dir | connected (Copy Guide: clipboard is not available in Slint 1.19 — routed to Export TXT) |

## Message dialog (reports.show_scroll_message/show_compact_message)

| Python element | Slint | Status |
| --- | --- | --- |
| info/warning/error dialog with long text + Close | generic message overlay (title+TextEdit+Close) for preview, health, version, validate, analyze, group/sort, dry-run, archive help, manage, composer, etc. | connected |
| `QMessageBox.question` (Clear/Dedupe/Target warning/Delayed start) | modal `PopupWindow` (`no-auto-close`) in `ui/dialogs.slint`: `QueueServices::confirm` no longer auto-yes — it records the request and answers "no" so the action cancels cleanly; the Confirm button arms a one-shot approval token and re-runs the original action, while Cancel discards the request without any action | connected |
| Tooltip/status tip per control (`_describe`) | Slint 1.19 has no custom tooltip; the same description is shown as fixed hint text on the Tools/Feature Hub pages and in the message dialog | connected as hints |

## window.py — state & shortcuts

| Python element | Slint/Rust | Status |
| --- | --- | --- |
| `resize(1220,760)`, `setMinimumSize(1000,640)`, `setWindowTitle` | Window properties + `version-text` | connected |
| Engine flag `--gallery-dl` forwarded as arguments (no shell) | `engine_mode()` in main.rs (test kept) | connected |
| Shortcuts Ctrl+O/S/Ctrl+Return/Ctrl+Shift+P/Ctrl+L/F5 | `FocusScope` in `ui/main.slint` forwards keys to application actions | connected (the scope wraps the whole window content) |
| Language EN/ID (`apply_language_to_ui` + translation pairs) | main EN/ID labels in Slint + help/export text EN/ID from gdl_reports; deeper dialog translations follow the crate text | connected for the main labels |
| Tray icon & finish notification | `notify_finished()` records a services message (`Finished`); there is no Slint tray | partial (log/dialog) |

## Crate wiring (as far as possible)

| Crate | Wired through | Status |
| --- | --- | --- |
| gdl_core | `find_gallery_dl`, `detect_config_path`, `dependency_status`, `app_data_dir`, `redact_sensitive_text`, `open_path`, `atomic_write_text`, `read_text_safely`, `safe_expand_path`, Job model | connected |
| gdl_queue | `QueueController::with_parts`, rebuild/debounce/delayed-start polling, start/pause/stop/retry/cancel, drain worker events, dedupe, filter/search, autosave restore, counts/ETA/log buffer, import reader | connected |
| gdl_worker | `DownloadWorkerFactory` as the controller `WorkerFactory` (subprocess argument list without a shell on worker threads) | connected |
| gdl_reports | export failed/logs/txt/error CSV/error HTML/audit HTML, log analyzer, dependency helper, archive help/config example, backup config/app-data, scan output, template pack/CSV/XLSX, save-read file helpers, `toggle_audit_mode`, `database_help_text` | connected |
| gdl_store | `FeatureStore` (FEATURE_DB): begin/mark/finish run, library result, history record/list/clear via `GuiServices` | connected |
| gdl_config | `parse_config_json` + `inspect_config` for Validate Config; the template JSON from the builder follows window.py | connected |
| gdl_links | URL recipes and target extraction used by Link Builder and Composer | connected |
| gdl_manage | accounts, library, schedules, recovery, and clipboard through Manage callbacks and application polling | connected |
## Manage and Link Builder

| Python source | Slint/Rust implementation |
| --- | --- |
| `management.py` | `ui/manage.slint`, `pages/manage.rs`, and callbacks in `app.rs` handle account profiles, library, schedules, cache, and clipboard settings |
| `link_builder.py` | `ui/link_builder.slint`, `pages/link_builder.rs`, and callbacks in `app.rs` handle recipe choice, batch input, preview, import/export, and adding to the queue |
| Account and cache action confirmations | Manage actions use the application's modal confirmation flow |

## Structured editors, Reports, and Composer Studio

| Python UI source | Slint component | Status |
| --- | --- | --- |
| `config_value_editor.py` (`StructuredConfigEditor`) | `ui/editor_config_value.slint::ConfigValueEditor` + `ConfigValueProps` | Connected: studio "Structured Value" tab; edits mirror into the studio draft (`extractor.<site>.<key>`) via `pages::editor_config_value` + callbacks in `pages::composer` |
| `content_filter_editor.py` (`ContentFilterEditor`) | `ui/editor_content_filter.slint::ContentFilterEditor` + `ContentFilterProps` | Connected: studio "File Types" tab edits the site `file-filter`; Apply/Reset stage set/remove in the draft |
| `path_rules_editor.py` (`PathRulesEditor`) | `ui/editor_path_rules.slint::PathRulesEditor` + `PathRulesProps` | Connected: studio "File Names & Folders" tab (filename/directory kinds); committed rules stage in the draft, in-progress forms keep snapshots per site+kind |
| `postprocessor_editor.py` (`PostprocessorEditor`) | `ui/editor_postprocessor.slint::PostprocessorEditor` + `PostprocessorProps` | Connected: studio "After downloading" tab (Python inserts it as studio tab 2); actions/settings stage in the draft, "More options" reports the catalog row (full catalog editor still pending) |
| `composer.py` Site Config Studio | `ui/composer.slint::SiteStudioDialog` | The catalog-driven editor supplements the four dedicated editor tabs |
| `composer.py` bundled examples (`load_config_example`) | Start tab picker in `ui/composer.slint` | Connected: titles/descriptions from `gdl_config::EXAMPLES`, "Use this example" loads the draft like config import |
| `composer.py` config helper (`check_config_draft`) | Preview > Config helper | Connected with `dependency_status()` (name → bool) passed to `config_helper_text` |
| `reports.py` panels (Tools page) | `ui/reports.slint::ReportsPanel` / `ArchivePanel` + `pages/reports.rs` | Connected: export/import-preview/snapshot/notify/command-builder/config-guide/service-policy/retry-strategy actions routed in `app.rs`; close-while-running confirmation + session autosave wired |
| `ui_shell.py` Tools queue actions | `ui/tools.slint` rows + `pages/tools.rs` | Connected: Sort by Service / Sort by Tag rows added and routed; queue sort stops while downloads run |
| `window.py` close behaviour | `pages/reports.rs::should_confirm_close` + `app.rs` close-request hook | Connected: confirmation modal via existing `ConfirmDialog`, autosave on close |

Deliberate deviation notes (stage-2 studio): Python editors were embedded
inline per option in the site form; in Slint they become separate studio tabs
that operate on the selected site (`file-filter`, `filename`/
`directory`, selected structured key, site postprocessor list), with the same
result in the config draft. Clippy for `gdl_app` is clean without
`allow(dead_code)` in the editor modules; test-only parity APIs
(`set_snapshot`/`row_tuples`/`value_pairs`) are marked `#[cfg(test)]`.
