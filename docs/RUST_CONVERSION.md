# Rust migration

The Cargo workspace is at the repository root. The application entry point is
`crates/gdl_app/src/main.rs` and the Slint views live in `crates/gdl_app/ui/`.
The archived implementation under `old/gallery_dl_app/` is the reference for
matching existing behavior and reading older profile data.

## Parity checks

- Run `cargo test --workspace --locked` for Rust regression tests, fixture
  comparisons, and Python interoperability checks.
- Install the archived Python package with `python -m pip install -e "./old[dev]"`
  before regenerating fixtures with `scripts/rust_parity/gen_*.py`.
- On Windows, build the Rust debug executable and run `py_screens.py` followed by
  `rust_screens.py` from `scripts/rust_parity/` to generate the visual comparison
  report in `.oc-logs/screens/`.

See the [UI checklist](../crates/gdl_app/UI_CHECKLIST.md) for the mapping from
Python screens to Slint and the remaining UI differences. Record any parity
claim with the corresponding fixture, test, or screenshot comparison.
