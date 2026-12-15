# Architecture

The root Cargo workspace contains the Rust desktop application. The Slint UI
binds to Rust controllers, with gallery-dl running as an external process.
The archived Python/PySide6 application lives under `old/`. It provides the
baseline for compatibility checks and retains its own packaging and tests.

| Crate | Responsibility |
| --- | --- |
| `gdl_app` | Slint UI, window and dialog state, and event wiring |
| `gdl_core`, `gdl_logic` | Models, command handling, redaction, parsing, and shared policies |
| `gdl_config`, `gdl_composer`, `gdl_links` | Configuration edits, job preparation, and link recipes |
| `gdl_queue`, `gdl_worker` | Queue lifecycle, process execution, progress, and cancellation |
| `gdl_store`, `gdl_manage` | SQLite state, credential vault, accounts, and schedules |
| `gdl_reports`, `gdl_tools` | Diagnostics, imports and exports, and engine and system tools |

Job options become command arguments. Saved defaults live in the active
gallery-dl configuration, and account profiles supply authentication through
runtime configuration. Preserve unknown fields and processing actions when
editing imported configs. Gallery-dl accumulates processing actions across
matching configuration levels.

Keep network and subprocess operations off the GUI thread. Pass process
arguments as structured lists, redact credentials before display and export,
and clean up temporary credential configurations. Keep the profile directory
and SQLite format compatible with existing installations.

The root `Cargo.toml` defines the Rust workspace version. The archived Python
application maintains its release metadata under `old/`.
