"""Execution boundaries for maintenance commands, linked trees, and clipboard input."""

import io
import os
import queue
import subprocess
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest
from PIL import Image

from gallery_dl_app import core
from gallery_dl_app.management import ManagementMixin
from gallery_dl_app.reports import scan_output_tree
from tests.test_config_guided_media import isolated_window
from tests.test_core import make_worker


@pytest.mark.parametrize("arguments", [
    "--config-status", "--config-create", "--config-open", "--cache-status",
    "--cache-show ALL", "--cache-clear ALL", "--clear-cache ALL",
    "--cache-vacuum", "--update-check", "-U",
])
def test_maintenance_commands_do_not_transform_existing_downloads(tmp_path, arguments):
    command = f"gallery-dl {arguments} -d {core.quote_arg_for_preview(str(tmp_path))} https://example.com/item"
    tasks = queue.Queue()
    tasks.put((0, core.parse_line(command)))
    worker = make_worker(task_queue=tasks, compress_enabled=True, convert_png_webp=True)
    process = MagicMock(stdout=io.StringIO(""), stderr=None, returncode=0)
    process.poll.return_value = 0
    with patch("gallery_dl_app.workers.subprocess.Popen", return_value=process), patch.object(worker, "maybe_compress") as transform:
        worker.run()
    transform.assert_not_called()
    assert tasks.unfinished_tasks == 0


@pytest.mark.parametrize("flag", ["--config-ignore", "--ignore-config"])
def test_both_ignore_config_aliases_override_the_gui_default(tmp_path, flag):
    config = tmp_path / "private-config.json"
    config.write_text("{}", encoding="utf-8")
    worker = make_worker(config_path=str(config))
    command = worker.build_command(core.parse_line(f"gallery-dl {flag} https://example.com/item"))
    assert "--config" not in command
    assert str(config) not in command


@pytest.mark.parametrize("url, expected", [
    ("https://coomer.st/onlyfans/user/CreatorABC", ("onlyfans", "CreatorABC")),
    ("https://kemono.cr/patreon/user/User_A9", ("patreon", "User_A9")),
    ("https://coomer.st/OnlyFans/User/NameCase", ("onlyfans", "NameCase")),
])
def test_service_identifiers_preserve_their_original_case(url, expected):
    assert core.parse_url_meta(url) == expected


@pytest.mark.parametrize("port", ["0", "65536", "invalid", ""])
def test_clipboard_inbox_rejects_invalid_ports(port):
    with isolated_window() as (_, window):
        window.clipboard_inbox_enabled = True
        window.clipboard_allowed_hosts = "example.com"
        window._last_clipboard_text = ""
        window.txt_commands.setPlainText("https://example.com/original")
        clipboard = SimpleNamespace(text=lambda: f"https://example.com:{port}/image.jpg")
        with patch("gallery_dl_app.management.QApplication.clipboard", return_value=clipboard):
            ManagementMixin._on_clipboard_changed(window)
        assert window.txt_commands.toPlainText() == "https://example.com/original"


def test_clipboard_inbox_accepts_a_valid_custom_port():
    with isolated_window() as (_, window):
        window.clipboard_inbox_enabled = True
        window.clipboard_allowed_hosts = "example.com"
        window._last_clipboard_text = ""
        window.txt_commands.clear()
        url = "https://example.com:8443/image.jpg"
        with patch("gallery_dl_app.management.QApplication.clipboard", return_value=SimpleNamespace(text=lambda: url)):
            ManagementMixin._on_clipboard_changed(window)
        assert window.txt_commands.toPlainText() == url


def test_clipboard_inbox_does_not_overfill_a_valid_queue():
    with isolated_window() as (_, window):
        window.clipboard_inbox_enabled = True
        window.clipboard_allowed_hosts = ""
        window._last_clipboard_text = ""
        original = "https://example.com/original"
        window.txt_commands.setPlainText(original)
        clipboard = SimpleNamespace(text=lambda: "https://example.com/new")
        with patch("gallery_dl_app.management.QApplication.clipboard", return_value=clipboard), patch.object(core, "MAX_QUEUE_JOBS", 1):
            ManagementMixin._on_clipboard_changed(window)
        assert window.txt_commands.toPlainText() == original
        assert window._last_clipboard_text == ""


@pytest.fixture
def linked_destination(tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    Image.new("RGB", (2, 2), "red").save(outside / "image.png")
    link = tmp_path / "destination"
    if os.name == "nt":
        result = subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(outside)], capture_output=True)
        assert result.returncode == 0, result.stderr.decode(errors="replace")
    else:
        link.symlink_to(outside, target_is_directory=True)
    return link, outside


@pytest.mark.parametrize("mode", ["zip", "convert", "7z"])
def test_postprocessing_does_not_follow_a_linked_destination_root(linked_destination, mode):
    link, outside = linked_destination
    archive = link.parent / (link.name + ".zip")
    archive.write_bytes(b"previous archive")
    job = core.parse_line(f"gallery-dl -d {core.quote_arg_for_preview(str(link))} https://example.com/item")
    worker = make_worker(compress_enabled=mode != "convert", convert_png_webp=mode == "convert", compress_format="7z" if mode == "7z" else "zip")
    with patch("gallery_dl_app.workers.shutil.which", return_value="7z"), patch("gallery_dl_app.workers.subprocess.Popen") as spawn:
        outcome = worker.maybe_compress(job)
    assert "failed" in outcome or "skipped" in outcome
    assert archive.read_bytes() == b"previous archive"
    assert not list(outside.glob("*.webp"))
    spawn.assert_not_called()


def test_output_scan_rejects_a_linked_root(linked_destination):
    link, _ = linked_destination
    with pytest.raises(ValueError, match="link|reparse"):
        scan_output_tree(link)
