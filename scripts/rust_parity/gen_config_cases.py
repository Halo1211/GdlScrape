"""Generate config parity fixtures for the Rust port from the Python implementation.

Usage: python scripts/rust_parity/gen_config_cases.py

Inputs are mined from string constants in ``tests/*.py`` (like
``gen_redact_cases.py``) and extended with curated cases per public function of
``config_maker`` / ``config_helper``. Every expected value is produced by the
Python implementation, so ``crates/gdl_config/tests/config_parity.rs`` can
compare the Rust port byte for byte.

Errors are recorded as ``{"err": "<ExceptionType>"}``. Functions that document
``ValueError`` record ``ValueError`` (``json.JSONDecodeError`` is normalized to
its ``ValueError`` base). Cases the Rust API cannot represent are skipped with a
comment: negative list indexes (``ConfigPathPart::Index`` is ``usize``) and
non-object config roots (``inspect_config`` takes ``&Map``).
"""
import ast
import json
import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "old"))
from gallery_dl_app import config_helper, config_maker  # noqa: E402

DEST = ROOT / "crates/gdl_config/tests/fixtures/config_cases.json"


def _utf8(text: str) -> bool:
    try:
        text.encode("utf-8")
        return True
    except UnicodeEncodeError:
        return False


def safe(fn, *args, **kwargs):
    try:
        return {"ok": fn(*args, **kwargs)}
    except ValueError as error:
        return {"err": "ValueError" if isinstance(error, json.JSONDecodeError) else type(error).__name__}
    except Exception as error:  # noqa: BLE001 - record unexpected outcomes for parity
        return {"err": type(error).__name__}


def _strings_from_tests(max_length: int = 400) -> list[str]:
    values = set()
    for path in sorted((ROOT / "old/tests").glob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if isinstance(node, ast.Constant) and isinstance(node.value, str):
                value = node.value
                if 0 < len(value) <= max_length and _utf8(value):
                    values.add(value)
    return sorted(values)


TEST_STRINGS = _strings_from_tests()

# ---------------------------------------------------------------------------
# Filter expressions: ast.parse(text, mode="eval") validity.
# ---------------------------------------------------------------------------

AST_ARTIFICIAL = [
    # Valid expressions covering the grammar.
    "x", "x and y", "x or y", "not x", "not not x", "x if y else z",
    "a if b else c if d else e", "lambda: 1", "lambda x, y=2, *args, **kw: x",
    "lambda x, /, y: 1", "x == y != z < w <= v > u >= t", "x in y", "x not in y",
    "x is y", "x is not y", "a | b ^ c & d << e >> f", "a + b - c",
    "a * b @ c / d // e % f", "-a + +b - ~c", "x ** -y", "await x", "f(1, 2, x=3, *a, **k)",
    "f(a for a in b if c)", "[x for x in y]", "[x for x in y if x]",
    "{x: y for x, y in z}", "{x, y}", "{x}", "{}", "[]", "[1, 2,]",
    "(1,)", "(1, 2)", "()", "{**a, 'b': 1}", "[*a, 1]", "(a := 1)",
    "(x := 1)", "[x := 1]", "f(x := 1)", "x[1]", "x[1:2]", "x[1:2:3]", "x[::]",
    "x[..., 1]", "x[1,]", "x.y.z", "'abc' 'def'", "r'raw'",
    "b'bytes'", "f'{x}'", "f'{x!r:>10}'", "f'{x:{width}}'", "f'{{}}'", "f'{x=}'",
    "1_000", "0x1F", "0o17", "0b101", "1.5e-3", ".5", "1.", "1j", "...", "True",
    "False", "None", "1if x else 2", "1or 2", "1and 2", "1in x", "not1",
    "(yield 1)", "(yield from x)", "x\r\n", "\nx", "# comment\nx", "x # comment",
    "x \\\n + y", "(x\n)", "(*a,)", "[*a]", "{*a}",
    # Invalid expressions covering each rejection path.
    "", "(", ")", "x and", "and x", "x = 1", "x; y", "1 2", "if x", "x if y",
    "lambda", "f(", "f(1,,2)", "[1 2]", "x[]", "x.", "*x", "*x,", "(*x)", "**x",
    "x =", "def f(): pass", "yield", "yield 1", "x := 1", "  x", "x\ny", "x;",
    "f(a=1, b)", "f(**k, *a)", "f(a for a in b, 2)", "a not b", "a is is b",
    "[1,,]", "x[1:2:3:4]", "....", "1e", "0x", "0xG", "0b102", "1_", "1__0",
    "ur'a'", "bu'a'", "bb'a'", "'''a", "lambda /: 1", "lambda x=1, y: 1",
    "f'{}'", "f'{'", "f'}'", "f'{x!q}'", "'\\x'", "'\\u12'", "'\\'", "r'\\'",
    "x\ny", "x # c\ny", "\x00", "x\x00", "x\u2028y",

]

FILTER_TEXTS = sorted(set(TEST_STRINGS) | set(AST_ARTIFICIAL))


def ast_valid(text: str) -> bool:
    try:
        ast.parse(text, mode="eval")
        return True
    except (SyntaxError, ValueError, TypeError, RecursionError):
        return False


filter_cases = [[text, ast_valid(text)] for text in FILTER_TEXTS]

# ---------------------------------------------------------------------------
# Config paths: validate_config_path and friends.
# ---------------------------------------------------------------------------

PATH_PARTS = [
    [], ["a"], ["A1"], ["a-b"], ["a_b"], ["a>b"], ["a>b>c"], [""], ["1a"], ["a b"],
    ["a."], [">a"], ["a>"], ["a>>b"], ["a[b]"], ["_a"], ["a[b]c"], ["a/b"],
    ["a.b"], ["postprocessor"], ["file-filter"], ["imgur>posts"],
    ["imgur>posts>comments"], ["é"], ["aé"], [0], [0, 1], ["a", 0], ["a", "b"],
    [0, "a"], ["extractor", "pixiv", "postprocessors", 0, "filter"],
]
# Negative indexes are rejected by Python but cannot be represented by the
# Rust ConfigPathPart::Index(usize); they are intentionally not in the fixture.
path_cases = []
for parts in PATH_PARTS:
    path_cases.append([parts, safe(config_maker.validate_config_path, tuple(parts))])

RESOLVE_RAW = ["", "extractor", "extractor.*.timeout", "extractor.*", "downloader.*.retries",
               "postprocessor.zip", "postprocessor.zip.compression", "postprocessor..x",
               "extractor.[Danbooru].threshold", "extractor.[DanbooruExtractor].threshold",
               "extractor.[danbooru].threshold", "extractor.[Booru].threshold",
               "extractor.[*].threshold", "extractor.pixiv.file-filter", "a.b", ".", "..",
               "extractor.[Gelbooru].tags", "extractor.[GelbooruV02].tags", "output.mode",
               "extractor.*.*", "extractor.*.postprocessors.*.filter"]
for text in TEST_STRINGS:
    if len(text) <= 120 and "." in text and all(c.isalnum() or c in "._-[]*" for c in text):
        RESOLVE_RAW.append(text)
RESOLVE_RAW = sorted(set(RESOLVE_RAW))
RESOLVE_PARAMS = [("", "", "", 0), ("pixiv", "", "", 0), ("pixiv", "artworks", "", 0),
                  ("", "user", "", 0), ("", "", "http", 0), ("pixiv", "", "http", 2)]
resolve_cases = [
    [raw, site, subcategory, downloader, index,
     safe(config_maker.resolve_config_path, raw, site=site, subcategory=subcategory,
          downloader=downloader, postprocessor_index=index)]
    for raw in RESOLVE_RAW for site, subcategory, downloader, index in RESOLVE_PARAMS
]

PATH_VALUE_INPUTS = [
    ({}, ["a"], None),
    ({"a": 1}, ["a"], None),
    ({"a": {"b": [10, 20]}}, ["a", "b", 1], "missing"),
    ({"a": {"b": [10, 20]}}, ["a", "b", 2], "missing"),
    ({"a": {"b": [10, 20]}}, ["a", "b", 0], None),
    ({"a": [{"b": 3}]}, ["a", 0, "b"], None),
    ({"a": "text"}, ["a", "b"], None),
    ({"a": 0}, ["a"], "default"),
    ({"a": False}, ["a"], "default"),
    ({"a": None}, ["a"], "default"),
]
path_value_cases = [
    [data, path, default, list(config_maker.config_path_value(data, tuple(path), default))]
    for data, path, default in PATH_VALUE_INPUTS
]

EDIT_INPUTS = [
    ({}, ["extractor", "pixiv", "timeout"], 30, False),
    ({}, ["extractor", "postprocessors", 0, "name"], "zip", False),
    ({}, ["extractor", "postprocessors", 2, "name"], "zip", False),
    ({"extractor": {"postprocessors": [{"name": "metadata"}]}},
     ["extractor", "postprocessors", 1, "name"], "zip", False),
    ({"extractor": {"postprocessors": {"name": "metadata"}}},
     ["extractor", "postprocessors", 0, "compression"], "deflate", False),
    ({"extractor": {"postprocessors": "zip"}},
     ["extractor", "postprocessors", 0, "compression"], "deflate", False),
    ({"extractor": {"postprocessors": ["zip"]}},
     ["extractor", "postprocessors", 0, "compression"], "deflate", False),
    ({"extractor": {"postprocessors": [{"name": "zip"}]}},
     ["extractor", "postprocessors", 0, "name"], None, True),
    ({"extractor": {"postprocessors": [{"name": "zip"}, {"name": "ugoira"}]}},
     ["extractor", "postprocessors", 8, "name"], "zip", False),
    ({"output": "invalid"}, ["output", "progress"], False, False),
    ({"output": {"progress": True}}, ["output"], None, True),
    ({"output": {"progress": True}}, ["output", "progress"], None, True),
    ({"output": {"progress": True}}, ["output", "missing"], None, True),
    ({"a": [1, 2]}, ["a", 2], 3, False),
    ({"a": [1, 2]}, ["a", 1], None, True),
    ({"a": [1, 2]}, ["a", 5], None, True),
    ({"a": [1, 2]}, ["a", 3], None, False),
    ({"a": {"postprocessors": [{"type": "zip"}]}},
     ["a", "postprocessors", 0, "compression"], "deflate", False),
]
edit_cases = [
    [data, path, value, remove, safe(config_maker.edit_config_path, data, tuple(path), value, remove=remove)]
    for data, path, value, remove in EDIT_INPUTS
]

CHANGE_INPUTS = [
    ({}, {}, []),
    ({"a": 1}, {"a": 1}, []),
    ({"a": 1}, {"a": 2}, []),
    ({"a": 1}, {}, []),
    ({}, {"a": 1}, []),
    ({"a": True}, {"a": 1}, []),
    ({"a": 1}, {"a": 1.0}, []),
    ({"a": [1]}, {"a": [1, 2]}, []),
    ({"a": {"b": 1}}, {"a": {"b": 2}}, []),
    ({"a": {"b": 1}}, {"a": {"b": 1, "c": 2}}, []),
    ({"directory": {"x": 1, "y": 2}}, {"directory": {"y": 2, "x": 1}}, []),
    ({"filename": ["a", "b"]}, {"filename": ["b", "a"]}, []),
    ({"z": 1, "a": 2}, {"z": 2, "a": 3}, []),
    ({"z": 1, "a": 2}, {"z": 1, "a": 2, "m": 0}, []),
    ({"a": 1}, {"b": 2}, ["prefix"]),
    ({"a": {"x": 1, "y": 2}}, {"a": {"x": 1}}, ["a"]),
]
change_cases = [
    [original, updated, prefix, [list(change) for change in config_maker.config_changes(original, updated, tuple(prefix))]]
    for original, updated, prefix in CHANGE_INPUTS
]

DELTA_INPUTS = [
    ({}, {}, {}),
    ({"a": 1}, {"a": 1}, {"a": 1}),
    ({"a": 1}, {"a": 1}, {"a": 2}),
    ({"a": 1, "b": 2}, {"a": 1}, {}),
    ({"a": 1}, {}, {"a": 2}),
    ({"a": {"x": 1, "y": 2}}, {"a": {"x": 1}}, {"a": {"x": 2}}),
    ({"a": {"x": 1, "imported": True}}, {"a": {"x": 1}}, {"a": {"x": 2}}),
    ({"directory": {"x": 1, "y": 2}}, {"directory": {"x": 1, "y": 2}},
     {"directory": {"y": 2, "x": 1}}),
    ({"a": [1, 2]}, {"a": [1, 2]}, {"a": [1, 2, 3]}),
    ({"a": True}, {"a": True}, {"a": 1}),
    ({"a": 1}, {"a": True}, {"a": 1}),
    ({"a": {"x": 1}}, {"a": {"x": 1}}, {"a": {"x": 1, "y": 2}}),
    ({"a": {"x": {"y": 1}}}, {"a": {"x": {"y": 1}}}, {"a": {"x": {"y": 2}}}),
    ({"a": "text"}, {"a": "text"}, {"a": "changed"}),
]
delta_cases = [
    [original, baseline, edited, config_maker.apply_config_delta(original, baseline, edited)]
    for original, baseline, edited in DELTA_INPUTS
]

SECRET_INPUTS = [
    {}, [], "", 0, None, {"a": 1}, {"password": "x"}, {"Password": "x"},
    {"nested": {"refresh-token": "x"}}, [{"client-secret": 1}, 2],
    {"cookies": {"sid": "x"}}, {"username": "alice"}, {"authorization": "Bearer x"},
]
secret_cases = [[value, config_maker.contains_config_secrets(value)] for value in SECRET_INPUTS]

# ---------------------------------------------------------------------------
# filename_example
# ---------------------------------------------------------------------------

FILENAME_PATTERNS = ["{title}/{num:>03}.{extension}", "{title} [{id}].json", "{filename!E}",
                     "{filename:999999999s}"]
for text in TEST_STRINGS:
    if len(text) <= 200 and ("{" in text or "}" in text):
        FILENAME_PATTERNS.append(text)
FILENAME_PATTERNS = sorted(set(FILENAME_PATTERNS))
filename_cases = [
    [pattern, site, safe(config_maker.filename_example, pattern, site)]
    for pattern in FILENAME_PATTERNS for site in ("pixiv",)
]

# ---------------------------------------------------------------------------
# Extractor catalog and page types
# ---------------------------------------------------------------------------

catalog = config_maker.installed_site_catalog()
catalog_section = {name: list(families) for name, families in catalog.items()}
page_type_sites = sorted(catalog) + ["", "unknown-site", "Pixiv", "2CH"]
page_types_section = [[site, list(config_maker.installed_page_types(site))] for site in page_type_sites]

# ---------------------------------------------------------------------------
# JSON config parsing
# ---------------------------------------------------------------------------

JSON_TEXTS = [
    "{}", '{"a": 1}', '{"a": 1, "b": [true, null, 1.5]}', "[]", "null", "1", '"text"',
    '{"a": 1, "a": 2}', '{"#a": 1, "#a": 2}', '{"a": 1, "a": 2, "#a": 3, "#a": 4}',
    '{"a": {"b": 2}, "a": {"c": 3}}', '{"a": NaN}', '{"a": Infinity}', '{"a": -Infinity}',
    '{"a": 1,}', '{a: 1}', "{'a': 1}", '{"a": 1} trailing', "", "   ",
    '{"a": 1e400}', '{"a": -1e400}', '{"a": 18446744073709551615}', '{"a": -9223372036854775808}',
    '{"a": "\\u00e9"}', '{"a": "\\ud83d\\ude00"}', '{"a": "\\n\\t\\"\\\\"}',
    '{"a": [1, 2, {"b": 3}]}', '{"a": true, "b": false, "c": null}',
    '{"postprocessor": {"meta": {"name": "metadata/json@post"}}}',
    '{"extractor": {"pixiv": {"postprocessors": [{"name": "zip"}]}}}',
    '\ufeff{}', '{"a": 01}', '{"a": .5}', '{"a": +1}', '{"a": 0x10}', '{"a": 1} {"b": 2}',
    '{"a": "\\ud800"}',
]
for path in sorted((ROOT / "old/tests/fixtures/configs").glob("*.json")):
    if path.stat().st_size <= 20000:
        JSON_TEXTS.append(path.read_text(encoding="utf-8"))
for path in sorted((ROOT / "old/gallery_dl_app/assets/config-examples").glob("*.json")):
    if path.stat().st_size <= 20000:
        JSON_TEXTS.append(path.read_text(encoding="utf-8"))
JSON_TEXTS = sorted(set(JSON_TEXTS))


def serde_representable(value, depth=0) -> bool:
    """Whether serde_json can round-trip this Python JSON value exactly enough."""
    if depth > 60:
        return False
    if value is None or isinstance(value, bool):
        return True
    if isinstance(value, int):
        return -(2 ** 63) <= value < 2 ** 64
    if isinstance(value, float):
        return math.isfinite(value)
    if isinstance(value, str):
        return _utf8(value)
    if isinstance(value, list):
        return all(serde_representable(item, depth + 1) for item in value)
    if isinstance(value, dict):
        return all(_utf8(key) and serde_representable(item, depth + 1) for key, item in value.items())
    return False


json_cases = []
for text in JSON_TEXTS:
    outcome = safe(config_helper.parse_config_json, text)
    if "ok" in outcome and not serde_representable(outcome["ok"]):
        continue
    json_cases.append([text, outcome])

# ---------------------------------------------------------------------------
# inspect_config / config_helper_text
# ---------------------------------------------------------------------------

REVIEW_INPUTS = [
    ({}, None),
    ({"extractor": []}, None),
    ({"extractor": "text", "output": 1, "postprocessor": [], "cache": None}, None),
    ({"filename": "x", "directory": "d", "archive": "a", "cookies": "c", "file-filter": "True",
      "postprocessors": [{"name": "zip"}], "sleep-request": 1, "timeout": 2, "retries": 3}, None),
    ({"extractor": {"file-filter": "x and (y"}}, None),
    ({"extractor": {"file-filter": "x and (y)"}}, None),
    ({"extractor": {"file-filter": ""}}, None),
    ({"extractor": {"file-filter": []}}, None),
    ({"extractor": {"file-filter": ["x", "y"]}}, None),
    ({"extractor": {"file-filter": ["x", 1]}}, None),
    ({"extractor": {"file-filter": None}}, None),
    ({"extractor": {"file-filter": False}}, None),
    ({"extractor": {"file-filter": 0}}, None),
    ({"extractor": {"file-filter": {}}}, None),
    ({"extractor": {"image-filter": "x = 1", "video-filter": "not x", "post-filter": "1 2",
                    "skip-filter": "x[1:]"}}, None),
    ({"extractor": {"archive": ""}}, None),
    ({"extractor": {"archive": "history.sqlite"}}, None),
    ({"extractor": {"postprocessor-options": "bad"}}, None),
    ({"extractor": {"postprocessor-options": None}}, None),
    ({"extractor": {"postprocessor-options": {}}}, None),
    ({"extractor": {"postprocessor-options": ""}}, None),
    ({"postprocessor-options": []}, None),
    ({"postprocessor-options": None}, None),
    ({"extractor": {"postprocessors": [{"name": "metadata"}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "unknown-action"}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "ugoira-mp4"}]}}, None),
    ({"extractor": {"postprocessors": ["metadata", "zip"]}}, None),
    ({"extractor": {"postprocessors": "zip"}}, None),
    ({"extractor": {"postprocessors": None}}, None),
    ({"extractor": {"postprocessors": [{"type": "metadata/json@post"}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "zip"}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "zip", "keep-files": True}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "zip", "keep-files": False}]}}, None),
    ({"extractor": {"postprocessors": [{"filter": "x and (y"}]}}, None),
    ({"postprocessor": {"preset": {"name": "zip"}},
      "extractor": {"postprocessors": ["preset"]}}, None),
    ({"postprocessor": {"preset": {"name": "unknown"}},
      "extractor": {"postprocessors": [{"type": "preset"}]}}, None),
    ({"postprocessor": {"preset": {}}, "extractor": {"postprocessors": ["preset"]}}, None),
    ({"postprocess": False, "extractor": {"postprocessors": [{"name": "zip"}]}}, None),
    ({"postprocess": "false", "extractor": {"postprocessors": [{"name": "zip"}]}}, None),
    ({"extractor": {"postprocess": False, "postprocessors": [{"name": "zip"}]}}, None),
    ({"extractor": {"pixiv": {"postprocess": True,
                              "postprocessors": [{"name": "zip"}]}}}, None),
    ({"extractor": {"postprocessors": [{"name": "ugoira"}]}}, None),
    ({"extractor": {"postprocessors": [{"name": "ugoira"}]}}, {}),
    ({"extractor": {"postprocessors": [{"name": "ugoira"}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira"}]}}, {"FFmpeg": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira"}]}}, {"mkvmerge": "yes"}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mode": "mkvmerge"}]}}, {"mkvmerge": False}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mode": "archive"}]}}, {}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mode": "auto"}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "extension": "mp4"}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "extension": "webm"}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mkvmerge-location": "parity-missing-tool"}]}},
     {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "ffmpeg-location": "parity-missing-tool"}]}},
     {"FFmpeg": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "ffmpeg-demuxer": "mkvmerge"}]}},
     {"mkvmerge": False}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mode": ""}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "mode": 0}]}}, {"mkvmerge": True}),
    ({"extractor": {"postprocessors": [{"name": "ugoira", "extension": None}]}}, {"mkvmerge": True}),
    ({"extractor": {"keywords": {"file-filter": "x = 1"}}}, None),
    ({"extractor": {"metadata": {"file-filter": "x = 1"}}}, None),
    ({"extractor": {"directory": {"file-filter": "x = 1"}}}, None),
    ({"extractor": {"pixiv": {"file-filter": "x = 1",
                              "nested": {"image-filter": "y = 2",
                                         "postprocessors": [{"name": "zip"}]}}}}, None),
    ({"extractor": {"headers": {"file-filter": "x = 1"}, "cookies": {"file-filter": "x = 1"}}}, None),
    ({"output": {"progress": True}, "downloader": {"http": {"timeout": 30}}}, None),
    ({"extractor": {"postprocessors": [{"name": "metadata", "filter": ["x", "y"]}]}}, None),
]
review_cases = []
text_cases = []
for data, dependencies in REVIEW_INPUTS:
    advice = config_helper.inspect_config(data, dependencies=dependencies)
    review_cases.append([data, dependencies, [[item.path, list(item.message)] for item in advice]])
    for indonesian in (False, True):
        text_cases.append([data, indonesian, dependencies,
                           config_helper.config_helper_text(data, indonesian=indonesian,
                                                            dependencies=dependencies)])

out = {
    "filter_expressions": filter_cases,
    "config_paths": path_cases,
    "resolve_config_path": resolve_cases,
    "config_path_value": path_value_cases,
    "edit_config_path": edit_cases,
    "config_changes": change_cases,
    "apply_config_delta": delta_cases,
    "contains_config_secrets": secret_cases,
    "filename_example": filename_cases,
    "installed_site_catalog": catalog_section,
    "installed_page_types": page_types_section,
    "parse_config_json": json_cases,
    "inspect_config": review_cases,
    "config_helper_text": text_cases,
}
DEST.parent.mkdir(parents=True, exist_ok=True)
DEST.write_text(json.dumps(out, ensure_ascii=False, indent=0), encoding="utf-8")
print({key: len(value) if isinstance(value, list) else len(value) for key, value in out.items()})
