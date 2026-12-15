"""Generate composer behavior fixtures using the Python implementation.

Usage: python scripts/rust_parity/gen_composer_cases.py

States are mined from every literal ``ComposerState(...)`` in the test suite
(including literal ``**mapping`` splats) and adapted from
``tests/test_core.py`` and ``tests/test_audit_regressions.py``. The fixture is
kept portable: it never embeds temporary directories or absolute machine
paths.

``argv_config_path`` cases carry a ``config_path`` for
``build_composer_argv_with_config``; the plain ``argv`` section stays usable by
harnesses that call ``build_composer_argv``. Paths resolve against the crate
root because cargo runs tests there: ``.`` is a directory, ``Cargo.toml`` is a
file, and ``composer-parity-missing.json`` does not exist.

``typed_errors`` only lists inputs where the Rust port also returns ``Err``;
the third element is the Python exception type (always ``ValueError``).
"""
import ast
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "old"))
from gallery_dl_app import composer  # noqa: E402

CRATE_DIR = ROOT / "crates/gdl_composer"
URL = "https://example.com/gallery/1"
_MISSING = object()


def _literal(node: ast.AST) -> object:
    """Return a literal AST value, or ``_MISSING`` when it is not literal."""
    try:
        return ast.literal_eval(node)
    except (ValueError, TypeError):
        return _MISSING


def _state_kwargs_from_tests() -> list[dict]:
    """Mine test constructors for literal ComposerState field values."""
    result = []
    for path in sorted((ROOT / "old/tests").glob("*.py")):
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"))
        except (OSError, SyntaxError):
            continue
        for node in ast.walk(tree):
            if not isinstance(node, ast.Call) or not (
                isinstance(node.func, ast.Name) and node.func.id == "ComposerState"
            ):
                continue
            values = {}
            for kw in node.keywords:
                if kw.arg is None:
                    # ``**mapping``: only a literal dictionary can be mined.
                    extra = _literal(kw.value)
                    if isinstance(extra, dict):
                        values.update(extra)
                    continue
                value = _literal(kw.value)
                if value is not _MISSING:
                    values[kw.arg] = value
            if values:
                result.append(values)
    return result


def _dedupe(cases: list[dict]) -> list[dict]:
    """Drop duplicates while preserving the deterministic first-seen order."""
    unique = []
    seen = set()
    for case in cases:
        key = json.dumps(case, sort_keys=True, ensure_ascii=False, default=str)
        if key not in seen:
            seen.add(key)
            unique.append(case)
    return unique


states = [
    {},
    # Curated combinations covering each argv branch.
    {"destination": "D:/Media", "retries": 4, "metadata_json": True, "archive_format": "zip"},
    {"use_active_config": False, "cookies_file": "cookies.txt", "cookies_update": False},
    {"cookies_browser": "firefox", "cookies_profile": "work", "cookies_domain": ".example.org"},
    {"archive_enabled": True, "archive_path": "history.sqlite", "windows_filenames": True},
    {"username": "alice", "auth_category": "reddit", "secret_key": "refresh-token", "secret_value": "secret"},
    {"extra_args": "--verbose --limit 3", "mode": "simulate", "file_range": "1-4"},
    {"exact_destination": True, "directory": ["a", "b"], "date_after": "2024-01-01", "date_before": "2024-12-31"},
    # tests/test_core.py::test_job_scope_emits_shared_values_as_overrides
    {"destination": "D:/Media", "directory": ["{category}", "{user[id]}"], "filename": "{id}.{extension}",
     "cookies_browser": "firefox", "archive_enabled": True, "archive_path": "D:/archive.sqlite3",
     "retries": 5, "timeout": 30, "file_range": "1-20"},
    # tests/test_core.py::test_compatibility_overrides_use_stable_config_option_form
    {"exact_destination": True, "destination": "D:/Exact", "directory": ["ignored", "for exact destination"],
     "sleep_429": "60-180", "date_after": "2025-01-01", "date_before": "2025-12-31",
     "user_agent": "browser", "windows_filenames": True},
    # tests/test_core.py::test_config_scope_uses_saved_defaults_without_duplicate_cli_values
    {"apply_to_config": True, "destination": "D:/Media", "filename": "{id}.{extension}",
     "cookies_browser": "firefox", "file_range": "1-20"},
    # tests/test_audit_regressions.py::test_cookie_update_choice_round_trips_for_file_and_browser
    {"cookies_file": "cookies.txt", "cookies_update": False},
    {"cookies_browser": "firefox", "cookies_update": False},
    # tests/test_core.py::test_browser_profile_and_domain_are_scoped_to_site
    {"auth_category": "twitter", "cookies_browser": "firefox", "cookies_profile": "Personal",
     "cookies_domain": ".twitter.com"},
    # tests/test_core.py::test_site_credentials_are_config_only_and_redacted_in_preview
    {"auth_category": "danbooru", "username": "account-name", "secret_key": "password",
     "secret_value": "api-key-value", "extra_auth_key": "client-secret", "extra_auth_value": "second-secret"},
    # Composer fields that argv generation must ignore, and no_input=False.
    {"urls": ["https://example.com/ignored"], "no_input": False},
    # Every mode flag and every archive format.
    *[{"mode": mode} for mode in ("simulate", "urls", "json", "keywords", "extractor")],
    *[{"archive_format": fmt} for fmt in ("zip", "cbz")],
    *_state_kwargs_from_tests(),
]
unique_states = _dedupe(states)

argv_cases = []
config_cases = []
for values in unique_states:
    state = composer.ComposerState(**values)
    argv_cases.append({
        "state": values,
        "url": URL,
        "result": composer.build_composer_argv(state, URL),
    })
    config_cases.append({
        "state": values,
        "existing": {},
        "site_blocks": {},
        "result": composer.build_composer_config(state),
    })

# URL handling: a blank URL adds no positional argument and surrounding space
# is stripped before the URL is appended.
for url in ("", "   ", f"  {URL}  "):
    values = {"file_range": "1-20"}
    argv_cases.append({
        "state": values,
        "url": url,
        "result": composer.build_composer_argv(composer.ComposerState(**values), url),
    })


def _config_path_argv(values: dict, url: str, config_path: str) -> dict:
    """Build one argv case whose portable ``config_path`` is resolved as documented."""
    state = composer.ComposerState(**values)
    if config_path == "Cargo.toml":
        # Resolve the file the same way cargo does when it runs crate tests.
        previous = Path.cwd()
        os.chdir(CRATE_DIR)
        try:
            result = composer.build_composer_argv(state, url, config_path=config_path)
        finally:
            os.chdir(previous)
    else:
        result = composer.build_composer_argv(state, url, config_path=config_path)
    return {"state": values, "url": url, "config_path": config_path, "result": result}


argv_config_path_cases = [
    # tests/test_core.py::test_composer_does_not_pass_a_directory_as_config_file
    _config_path_argv({"use_active_config": True}, URL, "."),
    # A missing config file is silently ignored.
    _config_path_argv({"use_active_config": True}, URL, "composer-parity-missing.json"),
    # tests/test_audit_round5.py::test_composer_argv_uses_expanded_config_path
    _config_path_argv({"use_active_config": True}, URL, "Cargo.toml"),
    # tests/test_core.py::test_config_scope_uses_saved_defaults_without_duplicate_cli_values
    _config_path_argv({"apply_to_config": True, "destination": "D:/Media", "filename": "{id}.{extension}",
                       "cookies_browser": "firefox", "file_range": "1-20"}, URL, "Cargo.toml"),
    # Ignoring the config still keeps job-only options.
    _config_path_argv({"use_active_config": False, "file_range": "2-3"}, URL, "Cargo.toml"),
]

# Second stage of test_switching_saved_auth_method_removes_stale_managed_credentials
# reuses the first stage's output as its existing config.
_auth_existing = {
    "extractor": {
        "pixiv": {
            "cookies": ["firefox"],
            "cookies-update": True,
            "username": "old-user",
            "password": "old-secret",
            "oauth-token": "old-custom-token",
            "parent-session": True,
            "username-display": "public-label",
            "custom-option": "preserved",
        }
    }
}
_credential_state = {"apply_to_config": True, "auth_category": "pixiv", "username": "new-user",
                     "secret_key": "password", "secret_value": "new-secret"}
_credential_result = composer.build_composer_config(
    composer.ComposerState(**_credential_state), existing=_auth_existing,
)

config_inputs = [
    # tests/test_core.py::test_config_merge_preserves_unknown_options
    {
        "state": {"destination": "D:/Media", "retries": 4, "metadata_json": True, "archive_format": "zip"},
        "existing": {
            "extractor": {
                "custom-option": 42,
                "pixiv": {"refresh-token": "keep"},
                "postprocessors": [{"name": "exec", "command": "notify"}],
            },
            "output": {"progress": False},
        },
        "site_blocks": {"pixiv": {"filename": "{id}.{extension}"}},
    },
    # tests/test_core.py::test_cleared_composer_settings_are_removed_but_unknowns_survive
    {
        "state": {},
        "existing": {
            "extractor": {
                "base-directory": "D:/Old",
                "directory": ["old"],
                "filename": "old.{extension}",
                "archive": "D:/old.sqlite3",
                "retries": 9,
                "cookies": ["firefox"],
                "custom-option": 42,
                "pixiv": {"refresh-token": "keep"},
                "postprocessors": [
                    {"name": "exec", "command": "notify"},
                    {"name": "metadata"},
                    {"name": "zip"},
                ],
            },
            "output": {"progress": False},
        },
        "site_blocks": {},
    },
    # tests/test_core.py::test_switching_saved_auth_method_removes_stale_managed_credentials
    {"state": _credential_state, "existing": _auth_existing, "site_blocks": {}},
    {"state": {"apply_to_config": True, "auth_category": "pixiv", "cookies_browser": "edge"},
     "existing": _credential_result, "site_blocks": {}},
    # tests/test_core.py::test_browser_profile_and_domain_are_scoped_to_site
    {
        "state": {"auth_category": "twitter", "cookies_browser": "firefox", "cookies_profile": "Personal",
                  "cookies_domain": ".twitter.com"},
        "existing": {},
        "site_blocks": {},
    },
    # tests/test_audit_regressions.py::test_cookie_update_choice_round_trips_for_file_and_browser
    {"state": {"cookies_file": "cookies.txt", "cookies_update": False}, "existing": {}, "site_blocks": {}},
    {"state": {"cookies_browser": "firefox", "cookies_update": False}, "existing": {}, "site_blocks": {}},
    # tests/test_audit_regressions.py::test_enabled_postprocessors_preserve_custom_options
    {
        "state": {"metadata_json": True, "info_json": True, "archive_format": "cbz"},
        "existing": {
            "extractor": {
                "postprocessors": [
                    {"name": "metadata", "filename": "custom.json", "mode": "custom", "event": "post"},
                    {"name": "metadata", "filename": "info.json", "event": "init", "indent": 4},
                    {"name": "zip", "extension": "cbz", "compression": "store", "keep-files": True},
                    {"name": "exec", "command": "notify"},
                ]
            }
        },
        "site_blocks": {},
    },
    # tests/test_audit_regressions.py::test_zip_postprocessor_preserves_custom_extension_until_format_changes
    {
        "state": {"archive_format": "zip"},
        "existing": {"extractor": {"postprocessors": [{"name": "zip", "extension": "bundle", "keep-files": True}]}},
        "site_blocks": {},
    },
    {
        "state": {"archive_format": "cbz"},
        "existing": {"extractor": {"postprocessors": [{"name": "zip", "extension": "bundle", "keep-files": True}]}},
        "site_blocks": {},
    },
    # A non-mapping extractor section is ignored, but site blocks still apply.
    {"state": {"destination": "D:/Media"}, "existing": {"extractor": []},
     "site_blocks": {"reddit": {"comments": 10}}},
    # A non-mapping config root becomes the composer's own mapping.
    {"state": {"destination": "D:/Media"}, "existing": [], "site_blocks": {}},
    # Site blocks merge into existing site dictionaries and replace non-mappings.
    {
        "state": {"destination": "D:/Media"},
        "existing": {"extractor": {"pixiv": {"refresh-token": "keep"}, "reddit": []}},
        "site_blocks": {"pixiv": {"filename": "{id}.{extension}"}, "reddit": {"comments": 10}},
    },
]
for item in config_inputs:
    values = item["state"]
    existing = item.get("existing", {})
    site_blocks = item.get("site_blocks", {})
    config_cases.append({
        "state": values,
        "existing": existing,
        "site_blocks": site_blocks,
        "result": composer.build_composer_config(
            composer.ComposerState(**values), existing=existing, site_blocks=site_blocks,
        ),
    })
config_cases = _dedupe(config_cases)

defaults_inputs = [
    {},
    {"extractor": {"directory": [], "cookies": ["firefox", "work", None, None, ".example.org"]}},
    {"extractor": {"cookies": "cookies.txt", "cookies-update": False, "archive": "a.sqlite",
                   "postprocessors": [{"name": "metadata"}, {"name": "metadata", "filename": "info.json"},
                                      {"name": "zip", "extension": "cbz"}]}},
    # tests/test_core.py::test_existing_config_defaults_are_read_back
    {"extractor": {"base-directory": "D:/Media", "directory": ["{category}", "{id}"], "cookies": ["edge"],
                   "archive": "D:/archive.sqlite3",
                   "postprocessors": [{"name": "metadata", "event": "init", "filename": "info.json"},
                                      {"name": "zip", "extension": "cbz"}]}},
    # tests/test_core.py::test_exact_destination_config_is_read_back
    {"extractor": {"base-directory": "D:/Exact", "directory": []}},
    # Non-mapping roots and extractor sections fall back to the defaults.
    {"extractor": []},
    [],
    # String booleans and a zip entry without a cbz extension.
    {"extractor": {"cookies-update": "false", "postprocessors": [{"name": "zip"}]}},
]

typed_inputs = [
    ("true", "boolean"), ("false", "boolean"), ("1", "boolean"), ("off", "boolean"),
    (" 42 ", "integer"), ("+7", "integer"), ("-7", "integer"),
    ("1.25", "number"), ("1e3", "number"), (" 2 ", "number"),
    ('{"a":[1]}', "json"), ("[1, 2]", "json"), ("true", "json"), ("null", "json"),
    ("", "null"), ("ignored", "null"),
    (" raw ", "text"), ("", "text"),
]
typed_values = [[text, kind, composer.parse_typed_config_value(text, kind)] for text, kind in typed_inputs]

# Only inputs where both implementations reject the value are listed.
typed_errors = []
for text, kind in [("maybe", "boolean"), ("", "boolean"), ("abc", "integer"), ("NaN", "number"),
                   ("inf", "number"), ("[1,", "json"), ("", "json"), ("NaN", "json"), ("bogus", "bogus")]:
    try:
        composer.parse_typed_config_value(text, kind)
    except ValueError:
        typed_errors.append([text, kind, "ValueError"])
    else:
        raise AssertionError(f"expected ValueError for {text!r} / {kind!r}")

redacted_inputs = [
    {"extractor": {"password": "secret", "username": "alice", "cookies": {"sid": "x"}}},
    {"refresh-token": "abc", "nested": [{"client-secret": "def"}]},
    {"password": "secret", "ok": 1, "nested": {"authorization": "Bearer x"}},
    {"cookies": {"sid": "x", "nested": {"token": "y"}}},
    [{"secret": "x"}, 1, "plain"],
    "plain",
]

out = {
    "argv": argv_cases,
    "argv_config_path": argv_config_path_cases,
    "config": config_cases,
    "config_defaults": [
        [data, composer.config_defaults(data)] for data in defaults_inputs
    ],
    "typed_values": typed_values,
    "typed_errors": typed_errors,
    "redacted": [
        [data, composer.redact_auth_config(data)] for data in redacted_inputs
    ],
}
dest = ROOT / "crates/gdl_composer/tests/fixtures/composer_cases.json"
dest.parent.mkdir(parents=True, exist_ok=True)
dest.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
print({key: len(value) for key, value in out.items()})
