# GdlScrape

[![CI](https://github.com/Halo1211/GdlScrape/actions/workflows/ci.yml/badge.svg)](https://github.com/Halo1211/GdlScrape/actions/workflows/ci.yml)

GdlScrape is a Rust desktop download manager with a Slint interface. It uses
[gallery-dl](https://github.com/mikf/gallery-dl) to extract and download media.
The application includes a visual queue, link builder, configuration editors,
job imports, account profiles, schedules, history, and reports.

## Download

Grab `GdlScrape.exe` from the [latest release](https://github.com/Halo1211/GdlScrape/releases/latest).
The executable is portable: install gallery-dl 1.32.14 or newer separately and
put it on your PATH (a Python installation with the `gallery_dl` module also
works). FFmpeg, yt-dlp, and 7-Zip are optional processing tools.

## Run from source

Install a current stable Rust toolchain and put gallery-dl 1.32.14 or newer on
your PATH. The application can also use a Python installation with the
`gallery_dl` module installed.

```powershell
python -m pip install "gallery-dl>=1.32.14"
cargo run --locked -p gdl_app --bin GdlScrape
```

Build an optimized executable with `cargo build --release --locked -p gdl_app`.
The Windows executable is `target/release/GdlScrape.exe`. Install gallery-dl
separately when distributing this executable. Optional processing tools include
FFmpeg, yt-dlp, and 7-Zip.

Published Python-based Windows bundles are described in the
[legacy guide](old/README.md).

## First download

1. Open **Add downloads** and paste URLs, or prepare URLs with **Link Builder**.
2. Choose the destination and review the generated command in **Preview**.
3. Select **Add to Queue**, then select **DOWNLOAD** when ready.

Use **Config** for reusable settings and **Manage → Accounts / Login** for
site authentication. See the [configuration guide](docs/CONFIG_MAKER_GUIDE.md)
and [starter examples](docs/CONFIG_EXAMPLES_REVIEW.md).

Application data lives under `~/.gallery_dl_gui_dashboard`. Keep copies of
configs and the database before switching between builds with an existing profile.

## Development

See the [contributor guide](CONTRIBUTING.md), [architecture](ARCHITECTURE.md),
[migration notes](docs/RUST_CONVERSION.md), and [changelog](CHANGELOG.md).
The Python/PySide6 source, tests, and bundler are archived under [old/](old/).

GdlScrape is released under the [MIT License](LICENSE). Report ordinary bugs in
[GitHub Issues](https://github.com/Halo1211/GdlScrape/issues) and follow the
[security policy](SECURITY.md) for private reports.
