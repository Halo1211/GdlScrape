"""Regenerate the bundled extractor catalog from the installed gallery-dl.

Run manually after upgrading gallery-dl:

    python scripts/rust_parity/gen_extractor_catalog.py

Writes ``crates/gdl_config/src/installed-extractors-v<version>.json`` and
prints the new file name so ``config_maker.rs`` can be updated.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "old"))

import gallery_dl.version  # noqa: E402
from gallery_dl_app.config_maker import (  # noqa: E402
    installed_page_types,
    installed_site_catalog,
)

version = gallery_dl.version.__version__
sites = installed_site_catalog()
data = {
    "gallery_dl_version": f"v{version}",
    "sites": {name: list(bases) for name, bases in sites.items()},
    "page_types": {
        name: list(installed_page_types(name)) for name in ["", *sites]
    },
}
target = ROOT / "crates/gdl_config/src" / f"installed-extractors-v{version}.json"
target.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(f"{target.name}: {len(data['sites'])} sites, {len(data['page_types'])} page-type entries")
