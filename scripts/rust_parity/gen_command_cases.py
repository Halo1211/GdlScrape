"""Generate command-parsing parity fixtures for the Rust port (run on Windows and POSIX separately)."""
import ast, json, re, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "old"))
from gallery_dl_app import core  # noqa: E402

texts, argvs = set(), set()
LOOKS = re.compile(r"(gallery-dl|gallery_dl|https?://|^-|\s-[A-Za-z]|python|\.exe|--)")
for path in sorted((ROOT / "old/tests").glob("*.py")):
    for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            if 0 < len(node.value) <= 600 and LOOKS.search(node.value):
                texts.add(node.value)
        elif isinstance(node, (ast.List, ast.Tuple)) and node.elts and all(
            isinstance(e, ast.Constant) and isinstance(e.value, str) for e in node.elts
        ):
            argvs.add(tuple(e.value for e in node.elts))
texts.update([
    'gallery-dl -d "C:\\My Files" https://x/a', "gallery-dl -vd out https://x", 'py -3 -m gallery_dl -o a=b URL',
    '"C:\\Program Files\\gdl\\gallery-dl.exe" --dest=D:\\x URL', "gallery-dl -D dir -- https://x", "  'quoted'  ",
    '"a\\\\"b c" d', "x\\\"y z", "gallery-dl.exe -i list.txt", "python3 -m gallery_dl --input-file f", "",
])
for t in list(texts):
    try:
        argvs.add(tuple(core.split_command(t)))
    except Exception:
        pass
argv_list = sorted(list(a) for a in argvs)

def safe(fn, *a):
    try:
        return {"ok": fn(*a)}
    except Exception as e:  # record that Python raised
        return {"err": type(e).__name__}

out = {
    "platform": sys.platform,
    "split_command": [[t, safe(core.split_command, t)] for t in sorted(texts)],
    "strip_wrapping_quotes": [[t, safe(core._strip_wrapping_quotes, t)] for t in sorted(texts)],
    "quote_arg_for_preview": [[t, safe(core.quote_arg_for_preview, t)] for a in argv_list for t in a][:3000],
    "expand_gallery_dl_short_options": [[a, safe(core.expand_gallery_dl_short_options, a)] for a in argv_list],
    "normalize_destination_argv": [[a, safe(core.normalize_destination_argv, a)] for a in argv_list],
    "is_gallery_dl_invocation": [[a, safe(core.is_gallery_dl_invocation, a)] for a in argv_list],
    "strip_gallery_dl_invocation": [[a, safe(core.strip_gallery_dl_invocation, a)] for a in argv_list],
    "extract_url_from_tokens": [[a, safe(core._extract_url_from_tokens, a, "FALLBACK")] for a in argv_list],
    "gallery_dl_command_has_source": [[a, safe(core._gallery_dl_command_has_source, a)] for a in argv_list],
    "extract_destination": [[a, safe(core.extract_destination, a)] for a in argv_list],
    "append_extra_args_to_command": [[t, safe(core.append_extra_args_to_command, t, "-o x=1 --verbose")] for t in sorted(texts)],
}
dest = ROOT / f"crates/gdl_core/tests/fixtures/command_cases_{'windows' if sys.platform == 'win32' else 'posix'}.json"
dest.write_text(json.dumps(out, ensure_ascii=False, indent=0), encoding="utf-8")
print({k: len(v) for k, v in out.items() if isinstance(v, list)})
