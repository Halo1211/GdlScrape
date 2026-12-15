"""Generate redaction parity fixtures for the Rust port from the Python implementation.

Usage: python scripts/rust_parity/gen_redact_cases.py
"""
import ast, json, re, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "old"))
from gallery_dl_app import core  # noqa: E402

INTEREST = re.compile(r"(?i)(pass|token|secret|auth|cookie|key|sig|session|ticket|jwt|credential|bearer|://|-p|-u|-C|-o|your)")

texts, argvs = set(), set()
for path in sorted((ROOT / "old/tests").glob("*.py")):
    tree = ast.parse(path.read_text(encoding="utf-8"))
    for node in ast.walk(tree):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            v = node.value
            if 0 < len(v) <= 600 and INTEREST.search(v):
                texts.add(v)
        elif isinstance(node, (ast.List, ast.Tuple)) and node.elts and all(
            isinstance(e, ast.Constant) and isinstance(e.value, str) for e in node.elts
        ):
            items = tuple(e.value for e in node.elts)
            if any(INTEREST.search(i) for i in items):
                argvs.add(items)

extra = [
    "--password 'top secret value' https://x/?item=1",
    "--password \"unterminated secret",
    "-o 'password=a b c' URL",
    "-oapi-key=XYZ",
    "--option=refresh-token=abc --verbose",
    "['gallery-dl', '-p', 'hunter2', 'https://x']",
    "{'Authorization': 'Bearer abc', 'other': 1}",
    "--header \"Authorization: Bearer x\" https://site/a",
    "--header=Cookie:session=abc https://site/a",
    "Cookie: a=b; c=d",
    "https://user:pw@host/p?X-Amz-Signature=zz&safe=1#access_token=tt",
    "https://x/?tokenizer=keep&username_display=keep&api%5Fkey=hide&a+b=1",
    "x.access-token = \"q w e\" y",
    "proxy.password: hunter2, next: ok",
    "-vp secret https://x",
    "-P secret",
    "tokenizer=word session=abc parent-session=x",
    "Your access token is\n\nAAA\nBBB\n\ndone",
    "line1\rpassword=x\x0bpassword=y z",
]
texts.update(extra)
for t in list(texts):
    argvs.add(tuple(t.split()))

cases = {
    "is_sensitive_option_key": sorted({w for t in texts for w in re.findall(r"[A-Za-z][A-Za-z0-9_.-]*", t)})[:4000],
    "redact_sensitive_text": sorted(texts),
    "redact_sensitive_argv": sorted(list(a) for a in argvs),
    "redact_oauth_output": sorted(t for t in texts if "your" in t.lower() or "\n" in t),
    "redact_sensitive_database_text": sorted(t for t in texts if "\n" in t or "\r" in t or " " in t) + ["a\nb\n", "password=1\r\npassword=2"],
}
out = {
    "is_sensitive_option_key": [[k, core.is_sensitive_option_key(k)] for k in cases["is_sensitive_option_key"]],
    "redact_sensitive_text": [[t, core.redact_sensitive_text(t)] for t in cases["redact_sensitive_text"]],
    "redact_sensitive_argv": [[a, core.redact_sensitive_argv(a)] for a in cases["redact_sensitive_argv"]],
    "redact_oauth_output": [[t, core.redact_oauth_output(t)] for t in cases["redact_oauth_output"]],
    "redact_sensitive_database_text": [[t, core.redact_sensitive_database_text(t)] for t in cases["redact_sensitive_database_text"]],
}
stream = []
for t in cases["redact_oauth_output"]:
    r = core.OAuthOutputRedactor()
    chunks = [t[i:i + 3] for i in range(0, len(t), 3)]
    stream.append([chunks, "".join(r.feed(c) for c in chunks) + r.finish()])
out["oauth_stream"] = stream
dest = ROOT / "crates/gdl_core/tests/fixtures/redact_cases.json"
dest.write_text(json.dumps(out, ensure_ascii=False, indent=0), encoding="utf-8")
print({k: len(v) for k, v in out.items()})
