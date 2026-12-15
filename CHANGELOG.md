# Changelog

## 1.0.6 - 2026-12-15

The Rust/Slint workspace is now the primary application; the Python/PySide6
implementation is archived under `old/`.

### Added

- Queue options and filter editing, Transfers multi-selection, and account cache actions.
- Linux CI coverage for every non-GUI crate so `cfg(unix)` code stays compilable.

### Changed

- Made the Rust/Slint workspace the primary application and moved the Python application to `old/`.
- Kept gallery-dl discovery and periodic session writes off the GUI thread.

### Fixed

- Matched the Python application's local-time naming for timestamped artifacts.
- Fixed recursive launches when forwarding commands to the external gallery-dl engine.
- Improved duplicate detection for large queues and isolated events from older worker batches.
- Matched Python for Mastodon instance validation, Windows disk space, CSV line endings, and version output.
- CSV/TXT import no longer panics on files whose line count is not a multiple of the 10-line sniffing window.
- The STOP button is enabled only while a run is active, like the Python application.
- Clicking a row in Transfers selects the row actually clicked (header offset and scroll position are respected).
- Link Builder can be closed again when the window is wider than 1500px; the wide layout is now tied to screen-capture mode instead of window width.
- Combo fields map every model entry to its index, so sites beyond the first six and Mastodon OAuth can be selected.
- Importing a config (or a bundled example) resets the staged studio/path draft instead of leaking edits into the imported config.
- Schedules saved from the GUI compute `next_run_at` in local time, matching the scheduler.
- Session autosave during a scheduled run keeps the manual queue instead of overwriting it with the scheduled command.
- Ctrl+O import is refused while a download is running instead of overwriting the editor under a live run.
- Cookie/archive combo choices are no longer reverted when a download starts.
- The Manage summary refresh button, the postprocessor `mtime` help text and the structured value placeholder now work.
- Invalid structured scalar input shows a parse error instead of being dropped silently.
- Link Builder drafts are stored under the site they were typed for, and its action buttons are disabled when there is nothing to act on.
- Queue/Log filter labels stay on the selected value, and odd site-search results no longer drop the last site.
- A recovered corrupt library database is reported in the log and a startup dialog.
- Clipboard Inbox settings are restored with the session; close-to-tray minimizes the window instead of exiting.
- Autosave flush reports a real write failure so the direct-write fallback runs.
- OAuth exit waiters identify their process by handle, not by site name.
- `gallery-dl --version` probes are bounded by a 12 second timeout.
- Closing the application waits for workers; if one is still running the close is delayed instead of finalizing the run.
- Opener child processes are reaped (no zombies on Unix).
- The Windows executable uses the GUI subsystem, so no console window opens, and it carries the application icon and version metadata.
- The screen-parity script no longer has a capture fallback pointing at another machine and treats size mismatches as failures.

## 1.0.5 — 2026-10-22

### Fixed

- Configuration and cache maintenance commands no longer trigger archive or
  image conversion of existing downloads.
- Both ignore-config aliases prevent injection of the GUI's selected config.
- Output scanning and postprocessing reject linked or junction root folders,
  preserving existing archives and files outside the intended destination.
- Clipboard Inbox rejects invalid ports and control characters and validates
  additions against queue limits before changing the current input.
- Service detection preserves case-sensitive creator identifiers.
- Structured config edits preserve whitespace in literal mapping keys,
  including space replacement rules and empty fallback keys.
- Queue status filters update as jobs change state; rebuilding the table retains
  completed results, transfer counts, and running status.

## 1.0.4 — 2026-10-15

### Fixed

- Simulation and inspection jobs no longer run the GUI's archive or WebP processing.
- Finished download threads remain valid while other workers are running, so
  stopping and closing a mixed batch cannot access deleted Qt objects.
- Queue input retains every line, and row actions revalidate drafts rejected by
  an earlier debounce instead of overwriting them with stale jobs.
- Site option edits replace dictionary values without restoring removed entries;
  rule order and explicit empty objects appear in the unsaved-change review.
- Decimal filter IDs with leading zeroes produce valid expressions.
- CSV/XLSX imports reject duplicate column names before losing source data.
- Cookies with empty values remain valid, and Link Builder rejects invalid ports.
- Tests release their widgets between cases and their Qt application before
  interpreter shutdown on Windows.

### Changed

- Windows packages use one GdlScrape executable with an internal download engine.
- Public documentation uses English and omits internal audit notes.
- CI builds Python distributions alongside lint and regression checks.

## 1.0.3 — 2026-10-05

### Added

- Link Builder with 97 recipes across 27 websites, multi-field batches, automatic
  URL detection, and TXT import/export.
- Fifteen starter configs with source links and explanations.
- Config helper for inherited settings, processing actions, filters, and required
  external tools.
- Guided editors for folder and filename rules, metadata locations, archive
  contents, media filters, and Pixiv animation formats.

### Fixed

- Version checks no longer reference a removed sidebar button.
- Prepared links are revalidated after manual edits and deduplicated before use.
- Blank job naming fields preserve saved site rules and download history behavior.
- Config imports reject invalid JSON without losing the current draft; editors
  preserve unknown values and named processing definitions.
- Windows bundles include dynamically loaded gallery-dl processing and downloader
  modules.

### Changed

- Application maintenance is consolidated under **Application and Files**.
- Project documentation is concise, in English, and uses sanitized screenshots.
- CI uses pytest to include both function-based and unittest regression tests.

## 1.0.2 — 2026-09-24

- Added a dedicated Config Builder and 645-path offline configuration reference.
- Added guided URL recipes, worker log filters, and site-specific OAuth guidance.
- Improved config draft saving, account selection, and URL handling.
- Included gallery-dl in the Windows portable folder and configuration assets in
  Python distributions.

## 1.01 — 2026-09-14

- Added guided account profiles, OAuth connection, and isolated account caches.
- Added site configuration, archive controls, and typed advanced options.
- Improved command parsing, credential redaction, import validation, crash
  recovery, and scheduling.
- Updated dependency requirements and strengthened temporary-file handling.

## 1.0 — 2026-09-01

- Introduced the GdlScrape desktop interface with job composition, parallel queue,
  history, library, schedules, and account profiles.
- Added TXT, CSV, and XLSX imports, diagnostic reports, and post-processing tools.
- Added English and Indonesian interfaces, dark and light themes, Windows
  packaging, and CI.
