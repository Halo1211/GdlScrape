# Changelog

## 1.0.9 - 2026-12-30

Reliability update for downloads, scheduling, and the desktop interface.

### Fixed

- SQLite startup, run preparation, result writes, and Management Center
  operations run in the background so database contention can leave the
  interface responsive. Job status, history, and library results commit together.
- Workers that exit without reporting completion are detected. The queue
  preserves results already sent, settles unfinished jobs, and caps pending
  display logs while keeping completion events.
- Scheduled runs record the occurrence and advance its next run in one
  transaction. Crash recovery can find the recorded run, and startup failure
  before workers take jobs can retry the schedule.
- Stop during run preparation prevents workers from launching. Closing
  waits for workers and pending database writes while the interface stays active.
- ZIP compression and application backups check cancellation while copying
  large files and before publishing completed archives.
- Workbook imports report an active chart sheet, the Link Builder validates
  bracketed hosts, and sessions with an unset config path load correctly.
- Configuration, account profiles, history, and queue imports handle stale
  data, missing files, and redacted credentials more consistently.

## 1.0.8 - 2026-12-23

Bug-fix and gallery-dl compatibility release.

### Changed

- Bundled gallery-dl reference data updated to 1.32.23: 434 extractor sites,
  645 documented config options, and refreshed parity fixtures.
- Six new starter configs from the official example and configuration manual:
  Unicode-safe Windows paths, a global WAL archive, yt-dlp delegation, polite
  retries, following links inside posts, and Windows-safe file names.

### Fixed

- Queue startup rollback no longer finalizes the failed run a second time when
  retained workers report late terminal events.
- Worker processes that survive a bounded termination are reaped in the
  background instead of being dropped as zombies; probe and legacy command
  paths no longer wait forever.
- WebP conversion uses the checked encoder and rejects images above libwebp's
  dimension limit instead of panicking the worker.
- ZIP post-processing and backups support entries above 4 GiB; the 7z archive
  path is normalized beside the source folder.
- Python expression and literal parsers enforce a recursion limit instead of
  overflowing the stack on crafted input.
- `unique_path` keeps non-UTF-8 file names; Unix process probes and disk-space
  accounting match Python on 32-bit and `hidepid` systems.
- Backups exclude prior archives case-insensitively on Windows; history and
  profile timestamps use local time.
- Slint combo boxes, spin controls, shortcuts, queue selection, clipboard
  inbox, log filters, and Composer site/mode pickers keep their displayed value
  in sync after programmatic updates.
- Scheduled and delayed starts refresh the account context; OAuth helpers are
  stopped on exit and while closing; temporary run configs are cleaned up.
- Library "Queue Selected" restores the saved command, folder, tag and account;
  schedule saves with inline credentials ask before saving disabled.
- Import previews read and parse files on a worker thread; cookies.txt
  validation is cached per file version.
- Dependency security: calamine 0.40 and rusqlite 0.44
  (`libsqlite3-sys` 0.41) address RUSTSEC-2026-0628 and RUSTSEC-2026-0459.

## 1.0.7 - 2026-12-17

GUI layout audit across every Slint screen, with the shared widgets and theme
tokens fixed first so one correction repairs every page that uses them.

### Changed

- Manage tables (Accounts, Schedules, Library) render one field per header
  column instead of a single concatenated string, so columns line up with
  their headers.
- Input controls share one 34px height token derived from the Python QSS box,
  replacing per-screen heights and workarounds.
- Dark-theme tab labels use a dimmer colour for better contrast against the
  selected tab.

### Fixed

- Overlapping, clipped, and cramped controls on the Dashboard, Composer, Site
  Studio, Manage, dialogs, tools, history, transfers, workers, and reports
  screens, including the 1000x640 minimum window, long text, empty data,
  light/dark themes, and English/Indonesian labels.
- Table rows and headers no longer drift out of alignment when scrolled or
  when rows have different content lengths.
- Site Studio option details and the Review tab now fit their panes, and the
  tab content is rebuilt correctly when switching tabs.
- Long labels and table cells now elide or reserve their wrapped height
  instead of being hard-clipped.

### Added

- Screenshot harness support for logical sizes through
  `GDL_SCREENSHOT_SIZE=WxH` and interactive Site Studio screens 67-75, used to
  verify the dialog layout.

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
