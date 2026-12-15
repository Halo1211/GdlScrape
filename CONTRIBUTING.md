# Contributing to GdlScrape

Run these commands from the repository root with a current stable Rust toolchain.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

CI runs the Rust checks on Windows and installs the archived Python package for
cross-implementation checks. To install the same Python dependencies locally:

```powershell
python -m pip install -e "./old[dev]"
```

To validate the archived application, run the following from `old/`.

```powershell
python -m ruff check .
$env:QT_QPA_PLATFORM = "offscreen"
python -m pytest -q
python -m build
```

Run the archived Windows bundler from `old/` with
`./scripts/build_windows.ps1`. Build the main Rust executable from the root with
`cargo build --release --locked -p gdl_app`.

Add regression coverage for changes to parsing, config preservation, storage,
workers, and credential handling. Check both themes for UI changes. See the
[architecture](ARCHITECTURE.md) and [migration notes](docs/RUST_CONVERSION.md)
for crate boundaries and parity utilities.

Include checks and known limitations in pull requests. Use demo data for
screenshots and keep credentials, private URLs, backups, and generated files
out of commits. Follow the [security policy](SECURITY.md) for private reports.
