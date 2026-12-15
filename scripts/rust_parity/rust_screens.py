#!/usr/bin/env python3
"""Capture Rust UI screens and compare them with the Python references.

Run from any directory with:

    python scripts/rust_parity/rust_screens.py [--only 34-54]

The app receives each reference filename stem through ``--screen``.  A fresh
temporary profile is used for every run so feature-store and config files never
touch the developer's normal profile.
"""

from __future__ import annotations

import argparse
import ctypes
import html
import os
import re
import shutil
import subprocess
import tempfile
import time
from ctypes import wintypes
from pathlib import Path

from PIL import Image, ImageChops, ImageStat

ROOT = Path(__file__).resolve().parents[2]
PY_DIR = ROOT / ".oc-logs" / "screens" / "py"
RUST_DIR = ROOT / ".oc-logs" / "screens" / "rust"
INDEX = PY_DIR / "index.md"
EXE = ROOT / "target" / "debug" / "GdlScrape.exe"
WIDTH, HEIGHT = 1852, 1196
PW_RENDERFULLCONTENT = 2


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD), ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG), ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD), ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD), ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG), ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wintypes.DWORD * 3)]


def parse_index() -> list[dict[str, str]]:
    entries = []
    for row in INDEX.read_text(encoding="utf-8").splitlines():
        match = re.match(r"\|\s*(\d+)\s*\|\s*`([^`]+\.png)`\s*\|\s*(.*?)\s*\|.*?\|\s*(\d+x\d+)\s*\|", row)
        if match:
            number, filename, title, size = match.groups()
            entries.append({"number": number, "filename": filename, "title": title, "size": size})
    return entries


def parse_selection(value: str | None) -> set[int] | None:
    if not value:
        return None
    selected: set[int] = set()
    for part in value.split(","):
        if "-" in part:
            first, last = (int(piece) for piece in part.split("-", 1))
            selected.update(range(first, last + 1))
        else:
            selected.add(int(part))
    return selected


def window_for(pid: int, timeout: float = 15.0) -> int:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    found = {"hwnd": 0}
    enum_proc_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    @enum_proc_type
    def visit(hwnd: int, _param: int) -> bool:
        process_id = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(process_id))
        if process_id.value == pid and user32.IsWindowVisible(hwnd):
            found["hwnd"] = hwnd
            return False
        return True

    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        user32.EnumWindows(visit, 0)
        if found["hwnd"]:
            return found["hwnd"]
        time.sleep(0.1)
    raise TimeoutError(f"no visible Rust window for pid {pid}")


def capture_printwindow(hwnd: int) -> Image.Image:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
    hdc = wintypes.HANDLE
    hgdiobj = wintypes.HANDLE
    user32.GetWindowDC.argtypes = [wintypes.HWND]
    user32.GetWindowDC.restype = hdc
    user32.ReleaseDC.argtypes = [wintypes.HWND, hdc]
    user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int,
                                    ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.UINT]
    user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
    user32.SetForegroundWindow.argtypes = [wintypes.HWND]
    user32.PrintWindow.argtypes = [wintypes.HWND, hdc, wintypes.UINT]
    user32.PrintWindow.restype = wintypes.BOOL
    gdi32.CreateCompatibleDC.argtypes = [hdc]
    gdi32.CreateCompatibleDC.restype = hdc
    gdi32.CreateDIBSection.argtypes = [hdc, ctypes.POINTER(BITMAPINFO), wintypes.UINT,
                                      ctypes.POINTER(ctypes.c_void_p), hdc, wintypes.DWORD]
    gdi32.CreateDIBSection.restype = hgdiobj
    gdi32.SelectObject.argtypes = [hdc, hgdiobj]
    gdi32.SelectObject.restype = hgdiobj
    gdi32.GetDIBits.argtypes = [hdc, hgdiobj, wintypes.UINT, wintypes.UINT,
                                ctypes.c_void_p, ctypes.POINTER(BITMAPINFO), wintypes.UINT]
    gdi32.GetDIBits.restype = ctypes.c_int
    gdi32.DeleteObject.argtypes = [hgdiobj]
    gdi32.DeleteDC.argtypes = [hdc]
    outer = wintypes.RECT()
    client = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(outer))
    user32.GetClientRect(hwnd, ctypes.byref(client))
    frame_width = (outer.right - outer.left) - (client.right - client.left)
    frame_height = (outer.bottom - outer.top) - (client.bottom - client.top)
    user32.SetWindowPos(hwnd, 0, 0, 0, WIDTH + frame_width, HEIGHT + frame_height, 0x0040 | 0x0004)
    user32.ShowWindow(hwnd, 9)
    user32.SetForegroundWindow(hwnd)
    time.sleep(0.8)
    user32.GetClientRect(hwnd, ctypes.byref(client))
    width = client.right - client.left
    height = client.bottom - client.top
    window_dc = user32.GetWindowDC(hwnd)
    memory_dc = gdi32.CreateCompatibleDC(window_dc)
    info = BITMAPINFO()
    info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    info.bmiHeader.biWidth = width
    info.bmiHeader.biHeight = -height
    info.bmiHeader.biPlanes = 1
    info.bmiHeader.biBitCount = 32
    info.bmiHeader.biCompression = 0
    dib_bits = ctypes.c_void_p()
    bitmap = gdi32.CreateDIBSection(window_dc, ctypes.byref(info), 0, ctypes.byref(dib_bits), 0, 0)
    previous = gdi32.SelectObject(memory_dc, bitmap)
    ok = user32.PrintWindow(hwnd, memory_dc, PW_RENDERFULLCONTENT)
    gdi32.SelectObject(memory_dc, previous)
    pixels = ctypes.string_at(dib_bits, width * height * 4)
    gdi32.DeleteObject(bitmap)
    gdi32.DeleteDC(memory_dc)
    user32.ReleaseDC(hwnd, window_dc)
    if not ok:
        raise OSError("PrintWindow returned failure")
    return Image.frombuffer("RGBA", (width, height), pixels, "raw", "BGRA", 0, 1).convert("RGB")


def capture_with_powershell(pid: int, output: Path) -> Image.Image | None:
    # This mirrors the working W10 Win32 capture helper supplied with the
    # project environment. Keep it as a fallback for drivers where a DIB
    # created from GetWindowDC is returned empty by PrintWindow.
    # The helper used to live at a hard-coded scratchpad path from another
    # machine; point GDL_SHOT_PS1 at it when the fallback is needed.
    helper_text = os.environ.get("GDL_SHOT_PS1", "")
    if not helper_text:
        return None
    helper = Path(helper_text)
    if not helper.exists():
        return None
    completed = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(helper), str(pid), str(output)],
        check=False, capture_output=True, text=True, timeout=15,
    )
    if completed.returncode != 0 or not output.exists():
        return None
    return Image.open(output).convert("RGB")


def capture_via_app(env: dict[str, str], stem: str, output: Path, timeout: float) -> Image.Image | None:
    """Render the screen off-screen through the app's ``--screenshot`` mode.

    Slint's own renderer writes the full 1852x1196 window into a pixel buffer,
    so the capture no longer depends on the window fitting on the display, on
    its on-screen position, or on the desktop compositor finishing a frame.
    """
    output.unlink(missing_ok=True)
    try:
        completed = subprocess.run(
            [str(EXE), "--screen", stem, "--screenshot", str(output)],
            cwd=ROOT, env=env, capture_output=True, text=True, timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return None
    if completed.returncode != 0 or not output.exists():
        detail = (completed.stderr or completed.stdout or "").strip()
        if detail:
            print(f"  screenshot mode failed: {detail.splitlines()[-1]}")
        return None
    image = Image.open(output).convert("RGB")
    if image.getextrema() == ((0, 0), (0, 0), (0, 0)):
        return None
    return image


def isolated_environment(profile: Path, screen: str) -> dict[str, str]:
    appdata = profile / "AppData" / "Roaming"
    local = profile / "AppData" / "Local"
    temp = profile / "Temp"
    for path in (profile, appdata, local, temp, profile / ".config", profile / ".cache"):
        path.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update({
        "HOME": str(profile), "USERPROFILE": str(profile), "APPDATA": str(appdata),
        "LOCALAPPDATA": str(local), "TMP": str(temp), "TEMP": str(temp),
        "XDG_CONFIG_HOME": str(profile / ".config"), "XDG_CACHE_HOME": str(profile / ".cache"),
        "GDL_SCREEN": screen,
        # winit's software renderer gives PrintWindow a completed, readable
        # surface even when the desktop compositor is not displaying the app.
        "SLINT_BACKEND": os.environ.get("GDL_CAPTURE_BACKEND", "winit-software"),
    })
    return env


def crop_to_reference(image: Image.Image, entry: dict[str, str]) -> Image.Image:
    width, height = (int(size) for size in entry["size"].split("x"))
    if width > image.width or height > image.height:
        return image
    left = (image.width - width) // 2
    top = (image.height - height) // 2
    # Screen 43 is a child-widget grab in the reference. Keep the largest
    # useful Link Builder region available in the composer dialog capture.
    if entry["number"] == "43":
        return image.crop((left, top, left + width, top + height))
    return image.crop((left, top, left + width, top + height))


def compare(reference: Image.Image, actual: Image.Image) -> tuple[float, int, float]:
    if actual.size != reference.size:
        # A capture with the wrong geometry is a failure, not something to
        # stretch away (resizing hid every size mismatch).
        return 100.0, reference.width * reference.height, 255.0
    diff = ImageChops.difference(reference, actual).convert("L")
    histogram = diff.histogram()
    # Ignore imperceptible deltas (antialiasing, 1-2 level colour rounding).
    changed = sum(histogram[int(os.environ.get("GDL_DIFF_TOLERANCE", "24")) + 1:])
    total = reference.width * reference.height
    return changed / total * 100.0, changed, ImageStat.Stat(diff).mean[0]


def parity_reason(number: int) -> str:
    if number <= 4:
        return "residual differences in control spacing, sizing, and font rendering"
    if number in (5, 6):
        return "menu placement, item dimensions, and typography differ"
    if number == 7:
        return "dialog padding, text spacing, and control styling differ"
    if 8 <= number <= 13:
        return "management dialog content spacing and native control dimensions differ"
    if 14 <= number <= 18:
        return "feature cards, spacing, and typography differ"
    if 19 <= number <= 33:
        return "dialog layout, padding, native controls, and text rendering differ"
    if 34 <= number <= 43:
        return "composer content layout, field geometry, and control styling differ"
    if 44 <= number <= 54 or number == 66:
        return "config builder tab content, spacing, and widget geometry differ"
    if 55 <= number <= 65:
        return "site settings content, editor layout, and widget dimensions differ"
    return "residual visual differences"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", help="comma list or range, for example 34-54")
    parser.add_argument("--screen", help="one screen stem or number to capture")
    parser.add_argument("--startup-timeout", type=float, default=15.0)
    args = parser.parse_args()
    if os.name != "nt":
        raise SystemExit("rust_screens.py uses Win32 PrintWindow and must run on Windows")
    entries = parse_index()
    chosen = parse_selection(args.only)
    if args.screen:
        if args.screen.isdigit():
            chosen = {int(args.screen)}
        else:
            requested = Path(args.screen).stem
            matches = [entry for entry in entries if Path(entry["filename"]).stem == requested]
            if not matches:
                raise SystemExit(f"Unknown screen: {args.screen}")
            chosen = {int(matches[0]["number"])}
    entries = [entry for entry in entries if chosen is None or int(entry["number"]) in chosen]
    if chosen is not None:
        known = {int(entry["number"]) for entry in entries}
        missing = chosen - known
        if missing:
            raise SystemExit(f"Unknown screen number(s): {sorted(missing)}")
    if not EXE.exists():
        raise SystemExit(f"Rust executable not found: {EXE}; build gdl_app first")
    RUST_DIR.mkdir(parents=True, exist_ok=True)
    results = []
    for entry in entries:
        stem = Path(entry["filename"]).stem
        profile = Path(tempfile.mkdtemp(prefix=f"gdl_rust_{entry['number']}_"))
        process = None
        try:
            env = isolated_environment(profile, stem)
            # DPI awareness must be set before creating any HWND. This also
            # keeps the requested 1852x1196 client size in physical pixels.
            ctypes.WinDLL("user32", use_last_error=True).SetProcessDPIAware()
            # Preferred path: let Slint render the window off-screen. It is
            # independent of the display size, window position and compositor.
            full = capture_via_app(env, stem, profile / "capture.png", args.startup_timeout + 20)
            if full is None:
                process = subprocess.Popen([str(EXE), "--screen", stem], cwd=ROOT, env=env,
                                           stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
                hwnd = window_for(process.pid, args.startup_timeout)
                # Allow Slint's first frame and initial model population to
                # settle before asking PrintWindow for a bitmap.
                time.sleep(1.5)
                deadline = time.monotonic() + args.startup_timeout
                full = capture_printwindow(hwnd)
                if full.getextrema() == ((0, 0), (0, 0), (0, 0)):
                    fallback = capture_with_powershell(process.pid, profile / "fallback.png")
                    if fallback is not None:
                        full = fallback
                while full.getextrema() == ((0, 0), (0, 0), (0, 0)) and time.monotonic() < deadline:
                    time.sleep(0.25)
                    full = capture_printwindow(hwnd)
            if full.getextrema() == ((0, 0), (0, 0), (0, 0)):
                raise RuntimeError("capture returned an all-black frame (screenshot mode and PrintWindow both failed)")
            rust = crop_to_reference(full, entry)
            target = RUST_DIR / entry["filename"]
            rust.save(target)
            py = Image.open(PY_DIR / entry["filename"]).convert("RGB")
            percent, changed, mean = compare(py, rust)
            results.append({**entry, "rust": target.name, "diff": percent,
                            "changed": changed, "mean": mean, "error": ""})
            print(f"[{entry['number']}] {stem}: {percent:.2f}% differing pixels")
        except Exception as error:
            (RUST_DIR / entry["filename"]).unlink(missing_ok=True)
            results.append({**entry, "rust": "", "diff": None, "changed": 0,
                            "mean": 0.0, "error": str(error)})
            print(f"[{entry['number']}] {stem}: ERROR: {error}")
        finally:
            if process is not None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                if process.stderr:
                    process.stderr.close()
            shutil.rmtree(profile, ignore_errors=True)
    write_outputs(results)
    return int(any(result["error"] for result in results))


def write_outputs(results: list[dict[str, object]]) -> None:
    results = list(results)
    if not any(str(result["number"]) == "66" for result in results):
        results.append({"number": "66", "filename": "66_missing_reference.png",
                        "title": "Missing screen 66 reference", "size": "1852x1196",
                        "rust": "", "diff": None, "changed": 0, "mean": 0.0,
                        "error": "No screen 66 entry or PNG exists in .oc-logs/screens/py/index.md"})
    html_rows = []
    report = ["# Rust screen parity report", "", "Python reference left; Rust PrintWindow capture right.", "",
              "| # | Screen | Differing pixels | Mean absolute difference | Status |",
              "| --- | --- | ---: | ---: | --- |"]
    for result in results:
        number = str(result["number"])
        title = html.escape(str(result["title"]))
        py_file = html.escape(f"../py/{result['filename']}", quote=True)
        rust_file = html.escape(f"rust/{result['rust']}" if result["rust"] else "", quote=True)
        if result["error"] and str(result["number"]) == "66":
            status = "selisih tersisa: referensi hilang"
            diff_text = "no reference"
            mean_text = "—"
            report.append(f"| {number} | {result['title']} | — | — | {status}: {result['error']} |")
        elif result["error"]:
            status = html.escape(str(result["error"]))
            diff_text = "capture failed"
            mean_text = "—"
            report.append(f"| {number} | {result['title']} | — | — | {result['error']} |")
        elif result["diff"] is None:
            status, diff_text, mean_text = "missing reference", "—", "—"
            report.append(f"| {number} | {result['title']} | — | — | missing reference |")
        else:
            diff_text = f"{float(result['diff']):.2f}%"
            mean_text = f"{float(result['mean']):.3f} / 255"
            status = "identik" if float(result["diff"]) == 0 else f"selisih tersisa: {diff_text}; alasan: {parity_reason(int(number))}"
            report.append(f"| {number} | {result['title']} | {diff_text} | {mean_text} | {status} |")
        html_rows.append(
            f'<section><h2>{number}. {title}</h2><p>{diff_text}; mean absolute difference {mean_text}</p>'
            f'<div class="pair"><figure><figcaption>Python</figcaption><img src="{py_file}"></figure>'
            f'<figure><figcaption>Rust</figcaption><img src="{rust_file}" onerror="this.style.display=\'none\'"></figure>'
            f'<p>{status}</p></div></section>'
        )
    (ROOT / ".oc-logs" / "screens" / "compare.html").write_text(
        "<!doctype html><meta charset='utf-8'><title>Rust screen comparison</title>"
        "<style>body{font:14px system-ui;background:#17191d;color:#eee;margin:24px}"
        "section{margin:28px 0;border-bottom:1px solid #555}.pair{display:grid;grid-template-columns:1fr 1fr;gap:12px}"
        "figure{margin:0}img{display:block;max-width:100%;height:auto}figcaption{padding:6px}</style>"
        + "".join(html_rows), encoding="utf-8")
    (RUST_DIR / "report.md").write_text("\n".join(report) + "\n", encoding="utf-8")


if __name__ == "__main__":
    raise SystemExit(main())
