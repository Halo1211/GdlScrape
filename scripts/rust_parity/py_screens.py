#!/usr/bin/env python3
"""Capture reference screenshots of the PySide6 GdlScrape user interface.

The Rust port is compared against these images. The script boots the real
Python application in an isolated profile, walks every reachable page, tab,
dialog and menu, and stores ``QWidget.grab()`` output under
``.oc-logs/screens/py/`` together with an ``index.md`` that explains how each
screen was opened.

Usage:
    python scripts/rust_parity/py_screens.py
    python scripts/rust_parity/py_screens.py --only composer
    python scripts/rust_parity/py_screens.py --keep-sandbox

Design notes:
- The native ``windows`` Qt platform plugin is used by default, so the
  reference images use the real Windows fonts. The ``offscreen`` plugin has no
  font database and renders every string as tofu boxes, which makes the
  references useless for parity work.
- ``HOME``/``USERPROFILE``/``APPDATA``/... point at a throw-away directory, so
  autosave, sessions, the library database and config edits never touch the
  developer's real profile. The sandbox is deleted at the end.
- Screen numbers are fixed (01-66) by ``SCREEN_SLOTS``. A failing screen is
  reported under its reserved number and never shifts the following images;
  the names match the ``--screen`` stems understood by
  ``crates/gdl_app`` and ``scripts/rust_parity/rust_screens.py``.
- Modal ``QDialog.exec()`` calls are stubbed to ``show()`` + ``Rejected`` so the
  walker can drive nested dialogs (Composer -> Site Studio) without blocking.
- ``QFileDialog`` is stubbed: native file pickers are OS chrome, not app UI.
- ``QMessageBox`` helpers show a real message box but return a safe answer
  (``No``/``Ok``), so confirmation dialogs can be photographed without any
  destructive action being taken.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import sys
import tempfile
import time
import traceback
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
OUT_DIR = REPO_ROOT / ".oc-logs" / "screens" / "py"

# --------------------------------------------------------------------------- #
# Isolated profile                                                             #
# --------------------------------------------------------------------------- #
# ``gallery_dl_app.core`` computes APP_DIR from Path.home() at import time, and
# several modules derive files from it, so the environment must be redirected
# before any application import happens.
SANDBOX = Path(tempfile.mkdtemp(prefix="gdl_screens_"))


def _configure_environment(sandbox: Path) -> None:
    home = sandbox
    appdata = sandbox / "AppData" / "Roaming"
    localappdata = sandbox / "AppData" / "Local"
    for path in (
        home,
        appdata,
        localappdata,
        sandbox / ".config",
        sandbox / ".cache",
        sandbox / ".local" / "share",
        sandbox / "Temp",
    ):
        path.mkdir(parents=True, exist_ok=True)
    os.environ["HOME"] = str(home)
    os.environ["USERPROFILE"] = str(home)
    os.environ["APPDATA"] = str(appdata)
    os.environ["LOCALAPPDATA"] = str(localappdata)
    os.environ["XDG_CONFIG_HOME"] = str(sandbox / ".config")
    os.environ["XDG_DATA_HOME"] = str(sandbox / ".local" / "share")
    os.environ["XDG_CACHE_HOME"] = str(sandbox / ".cache")
    os.environ["TMP"] = str(sandbox / "Temp")
    os.environ["TEMP"] = str(sandbox / "Temp")
    # The capture target is 1852x1196 *physical* pixels. A scale factor of 1
    # keeps devicePixelRatio at 1 so a logical resize produces exactly that.
    # ``windows`` keeps the real font database (``offscreen`` renders tofu).
    default_platform = "windows" if sys.platform == "win32" else "offscreen"
    os.environ.setdefault("QT_QPA_PLATFORM", default_platform)
    os.environ.setdefault("QT_SCALE_FACTOR", "1")
    os.environ.setdefault("QT_ENABLE_HIGHDPI_SCALING", "0")
    os.environ.setdefault("QT_AUTO_SCREEN_SCALE_FACTOR", "0")
    os.environ.setdefault("QT_LOGGING_RULES", "qt.qpa.*=false")


_configure_environment(SANDBOX)
sys.path.insert(0, str(REPO_ROOT / "old"))

from PySide6.QtCore import QEventLoop, QPoint, QSize, QTimer  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication,
    QComboBox,
    QDialog,
    QFileDialog,
    QMenu,
    QMessageBox,
    QPushButton,
    QScrollArea,
    QTabWidget,
    QTableWidget,
    QWidget,
)

from gallery_dl_app.application import create_application  # noqa: E402
from gallery_dl_app.config_value_editor import StructuredConfigEditor  # noqa: E402
from gallery_dl_app.content_filter_editor import ContentFilterEditor  # noqa: E402
from gallery_dl_app.link_builder import LinkBuilder  # noqa: E402
from gallery_dl_app.path_rules_editor import PathRulesEditor  # noqa: E402

TARGET_WIDTH = 1852
TARGET_HEIGHT = 1196

SAMPLE_DATABASE = """# Artist One
https://example.com/artist/one
https://example.com/artist/one
# Artist Two
gallery-dl -d "downloads/ArtistTwo" https://example.com/artist/two --range 1-5
https://www.instagram.com/p/ABC123/
"""


# --------------------------------------------------------------------------- #
# Fixed screen list                                                            #
# --------------------------------------------------------------------------- #
@dataclass(frozen=True)
class ScreenSlot:
    """One reserved screenshot number and the capture name that fills it."""

    number: int
    name: str


# The numbering is part of the contract with the Rust parity runner: it feeds
# each file stem to ``GdlScrape.exe --screen <stem>``. Keep this list in sync
# with ``.oc-logs/screens/py/index.md`` and never renumber to hide a failure.
SCREEN_SLOTS: tuple[ScreenSlot, ...] = (
    ScreenSlot(1, "main_transfer"),
    ScreenSlot(2, "main_log"),
    ScreenSlot(3, "main_workers"),
    ScreenSlot(4, "main_history"),
    ScreenSlot(5, "main_queue_tools_menu"),
    ScreenSlot(6, "main_queue_context_menu"),
    ScreenSlot(7, "help_center"),
    ScreenSlot(8, "manage_application_and_files"),
    ScreenSlot(9, "manage_library"),
    ScreenSlot(10, "manage_schedules"),
    ScreenSlot(11, "manage_clipboard_urls"),
    ScreenSlot(12, "manage_accounts_login"),
    ScreenSlot(13, "manage_menu_cache_tools"),
    ScreenSlot(14, "feature_hub_profiles"),
    ScreenSlot(15, "feature_hub_archive"),
    ScreenSlot(16, "feature_hub_compress"),
    ScreenSlot(17, "feature_hub_system"),
    ScreenSlot(18, "feature_hub_interface"),
    ScreenSlot(19, "queue_tools_command_preview"),
    ScreenSlot(20, "queue_tools_dedupe_confirmation"),
    ScreenSlot(21, "queue_options_options_catalog"),
    ScreenSlot(22, "queue_options_visual_filter_builder"),
    ScreenSlot(23, "advanced_service_rate_policy"),
    ScreenSlot(24, "advanced_retry_strategy"),
    ScreenSlot(25, "advanced_group_sort_queue"),
    ScreenSlot(26, "advanced_dry_run_validator"),
    ScreenSlot(27, "report_log_analyzer"),
    ScreenSlot(28, "report_dependency_helper"),
    ScreenSlot(29, "report_archive_help"),
    ScreenSlot(30, "report_audit_mode_message"),
    ScreenSlot(31, "system_health_check"),
    ScreenSlot(32, "system_validate_config_confirmation"),
    ScreenSlot(33, "confirm_clear_input"),
    ScreenSlot(34, "composer_how_to_use"),
    ScreenSlot(35, "composer_1_links_and_destination"),
    ScreenSlot(36, "composer_2_options_for_these_jobs"),
    ScreenSlot(37, "composer_login_for_these_jobs"),
    ScreenSlot(38, "composer_sites"),
    ScreenSlot(39, "composer_preview"),
    ScreenSlot(40, "composer_preview_final_command"),
    ScreenSlot(41, "composer_preview_merged_config"),
    ScreenSlot(42, "composer_preview_config_helper"),
    ScreenSlot(43, "composer_link_builder"),
    ScreenSlot(44, "config_builder_start_here"),
    ScreenSlot(45, "config_builder_how_to_use"),
    ScreenSlot(46, "config_builder_defaults"),
    ScreenSlot(47, "config_builder_options"),
    ScreenSlot(48, "config_builder_login_cookies"),
    ScreenSlot(49, "config_builder_sites"),
    ScreenSlot(50, "config_builder_preview"),
    ScreenSlot(51, "config_builder_preview_final_command"),
    ScreenSlot(52, "config_builder_preview_changes_explained"),
    ScreenSlot(53, "config_builder_preview_merged_config"),
    ScreenSlot(54, "config_builder_preview_config_helper"),
    ScreenSlot(55, "site_studio_website_settings"),
    ScreenSlot(56, "site_studio_website_settings_filter_editor"),
    ScreenSlot(57, "site_studio_website_settings_path_rules"),
    ScreenSlot(58, "site_studio_after_downloading"),
    ScreenSlot(59, "site_studio_all_gallery_dl_settings"),
    ScreenSlot(60, "site_studio_all_gallery_dl_settings_structured_editor"),
    ScreenSlot(61, "site_studio_download_history"),
    ScreenSlot(62, "site_studio_review_changes"),
    ScreenSlot(63, "site_studio_more_tools"),
    ScreenSlot(64, "site_studio_more_tools_all_settings"),
    ScreenSlot(65, "site_studio_more_tools_custom_option"),
    # ``--screen 66`` in gdl_app opens Config Builder with tab 0 and preview 0.
    ScreenSlot(66, "config_builder_start_here_preview"),
)

EXPECTED_SCREEN_COUNT = 66

SLOT_BY_NAME: dict[str, ScreenSlot] = {slot.name: slot for slot in SCREEN_SLOTS}
if len(SLOT_BY_NAME) != len(SCREEN_SLOTS):
    raise RuntimeError("SCREEN_SLOTS contains duplicate capture names")
if len(SCREEN_SLOTS) != EXPECTED_SCREEN_COUNT:
    raise RuntimeError(f"SCREEN_SLOTS must contain exactly {EXPECTED_SCREEN_COUNT} screens")
if [slot.number for slot in SCREEN_SLOTS] != list(range(1, EXPECTED_SCREEN_COUNT + 1)):
    raise RuntimeError("SCREEN_SLOTS must be numbered consecutively from 01")


# --------------------------------------------------------------------------- #
# Helpers                                                                      #
# --------------------------------------------------------------------------- #
def slug(text: object) -> str:
    """Turn arbitrary UI text into a stable, filesystem-friendly slug."""
    value = re.sub(r"[^a-z0-9]+", "_", str(text).lower())
    return value.strip("_") or "screen"


def hidden_note(was_visible: bool) -> str:
    """Explain that a tab is normally hidden in the current dialog mode."""
    return "" if was_visible else " (tab hidden by default in this mode; forced visible for capture)"


def settle(app: QApplication, milliseconds: int = 40) -> None:
    """Process pending Qt work for a short, bounded amount of time."""
    app.processEvents()
    loop = QEventLoop()
    QTimer.singleShot(milliseconds, loop.quit)
    loop.exec()
    app.processEvents()


def wait_for(app: QApplication, predicate, timeout_ms: int = 4000) -> bool:
    deadline = time.monotonic() + timeout_ms / 1000.0
    while time.monotonic() < deadline:
        if predicate():
            return True
        settle(app, 50)
    return bool(predicate())


def _is_window(widget: QWidget) -> bool:
    try:
        return widget.isWindow()
    except RuntimeError:
        return False


def _visible_new_windows(
    app: QApplication, before_ids: set[int], created: list[QWidget]
) -> list[QWidget]:
    """New visible windows in creation order, then any untracked ones."""
    windows: list[QWidget] = []

    def add(widget: QWidget) -> None:
        try:
            if id(widget) in before_ids or not widget.isVisible():
                return
        except RuntimeError:
            return
        if widget not in windows:
            windows.append(widget)

    for widget in created:
        add(widget)
    for widget in app.allWidgets():
        if _is_window(widget):
            add(widget)
    return windows


def _close_widget(widget: QWidget) -> None:
    try:
        if widget.isVisible():
            widget.close()
    except RuntimeError:
        pass


def _scroll_to_widget(widget: QWidget) -> None:
    """Scroll the nearest QScrollArea so ``widget`` becomes visible."""
    parent = widget.parentWidget()
    while parent is not None:
        if isinstance(parent, QScrollArea):
            parent.ensureWidgetVisible(widget, 24, 24)
            return
        parent = parent.parentWidget()


# --------------------------------------------------------------------------- #
# Screenshot recorder                                                          #
# --------------------------------------------------------------------------- #
@dataclass
class ScreenEntry:
    number: int
    filename: str
    title: str
    how_to_open: str
    widget: str
    size: str


@dataclass
class ScreenRecorder:
    out_dir: Path
    app: QApplication
    entries: list[ScreenEntry] = field(default_factory=list)
    failures: list[tuple[int | None, str, str]] = field(default_factory=list)
    saved_numbers: set[int] = field(default_factory=set)
    started_at: str = field(default_factory=lambda: time.strftime("%Y-%m-%d %H:%M:%S"))

    def save(
        self,
        widget: QWidget | None,
        name: str,
        title: str,
        how_to_open: str,
        widget_name: str | None = None,
    ) -> None:
        if widget is None:
            raise RuntimeError(f"{name}: widget is None")
        slot = SLOT_BY_NAME.get(name)
        if slot is None:
            raise RuntimeError(f"{name}: capture name is not in SCREEN_SLOTS")
        if slot.number in self.saved_numbers:
            raise RuntimeError(f"{name}: screen {slot.number:02d} was already captured")
        settle(self.app, 30)
        pixmap = widget.grab()
        if pixmap.isNull():
            raise RuntimeError(f"{name}: QWidget.grab() returned a null pixmap")
        number = slot.number
        filename = f"{number:02d}_{slug(name)}.png"
        path = self.out_dir / filename
        if not pixmap.save(str(path), "PNG"):
            raise RuntimeError(f"{name}: could not write {path}")
        self.saved_numbers.add(number)
        self.entries.append(
            ScreenEntry(
                number=number,
                filename=filename,
                title=title,
                how_to_open=how_to_open,
                widget=widget_name or type(widget).__name__,
                size=f"{pixmap.width()}x{pixmap.height()}",
            )
        )
        print(f"[{number:02d}] {filename:<58} {pixmap.width()}x{pixmap.height()}  {title}")

    def fail(self, name: str, error: object) -> None:
        slot = SLOT_BY_NAME.get(name)
        number = slot.number if slot else None
        message = str(error) or error.__class__.__name__
        self.failures.append((number, name, message))
        label = f"{number:02d}" if number is not None else "??"
        print(f"[!!] [{label}] {name}: {message}", file=sys.stderr)
        traceback.print_exc()

    def write_index(self) -> Path:
        self.out_dir.mkdir(parents=True, exist_ok=True)
        lines = [
            "# GdlScrape Python UI screenshots",
            "",
            "Generated by `scripts/rust_parity/py_screens.py` on "
            f"{self.started_at}.",
            "",
            f"- Window: {TARGET_WIDTH}x{TARGET_HEIGHT} physical pixels (devicePixelRatio 1).",
            "- Qt platform: native Windows plugin (real Windows fonts).",
            "- Theme: Dark. Language: English.",
            "- Every image is a `QWidget.grab()` of the widget named in the table.",
            "- Screen numbers are fixed 01-66; a failed screen keeps its number.",
            "- The app runs with a temporary `HOME`/`USERPROFILE`/`APPDATA`, so no "
            "user setting or autosave is preserved.",
            "",
            "| # | File | Screen | Widget | Size | How to open |",
            "| --- | --- | --- | --- | --- | --- |",
        ]
        for entry in sorted(self.entries, key=lambda item: item.number):
            lines.append(
                f"| {entry.number} | `{entry.filename}` | {entry.title} | "
                f"`{entry.widget}` | {entry.size} | {entry.how_to_open} |"
            )
        if self.failures:
            lines.extend(["", "## Not captured", ""])
            for number, name, message in self.failures:
                label = f"[{number:02d}] " if number is not None else ""
                lines.append(f"- {label}`{name}`: {message}")
        path = self.out_dir / "index.md"
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path


# --------------------------------------------------------------------------- #
# Non-blocking dialog harness                                                  #
# --------------------------------------------------------------------------- #
@contextmanager
def patched_dialogs(app: QApplication):
    """Make modal dialogs non-blocking and file pickers harmless.

    Yields the list of dialogs created through ``QDialog.exec()`` or the
    ``QMessageBox`` helpers, in creation order.
    """
    created: list[QWidget] = []
    original_exec = QDialog.exec
    original_question = QMessageBox.question
    original_information = QMessageBox.information
    original_warning = QMessageBox.warning
    original_critical = QMessageBox.critical
    original_open = QFileDialog.getOpenFileName
    original_open_many = QFileDialog.getOpenFileNames
    original_save = QFileDialog.getSaveFileName
    original_directory = QFileDialog.getExistingDirectory

    def fake_exec(dialog, *args, **kwargs):
        dialog.show()
        dialog.raise_()
        app.processEvents()
        created.append(dialog)
        return QDialog.DialogCode.Rejected

    def make_box(icon, parent, title, text, *args, **kwargs):
        box = QMessageBox(parent)
        box.setIcon(icon)
        box.setWindowTitle(str(title))
        box.setText(str(text))
        buttons = kwargs.get("buttons", args[0] if args else QMessageBox.StandardButton.Ok)
        try:
            box.setStandardButtons(buttons)
        except (TypeError, ValueError):
            box.setStandardButtons(QMessageBox.StandardButton.Ok)
        default = kwargs.get("defaultButton", args[1] if len(args) > 1 else None)
        if default is not None:
            try:
                box.setDefaultButton(default)
            except (TypeError, ValueError):
                pass
        box.show()
        app.processEvents()
        created.append(box)
        return box

    def question(parent, title, text, buttons=QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No, defaultButton=QMessageBox.StandardButton.No):
        make_box(QMessageBox.Icon.Question, parent, title, text, buttons, defaultButton)
        return QMessageBox.StandardButton.No

    def information(parent, title, text, buttons=QMessageBox.StandardButton.Ok, defaultButton=QMessageBox.StandardButton.Ok):
        make_box(QMessageBox.Icon.Information, parent, title, text, buttons, defaultButton)
        return QMessageBox.StandardButton.Ok

    def warning(parent, title, text, buttons=QMessageBox.StandardButton.Ok, defaultButton=QMessageBox.StandardButton.Ok):
        make_box(QMessageBox.Icon.Warning, parent, title, text, buttons, defaultButton)
        return QMessageBox.StandardButton.Ok

    def critical(parent, title, text, buttons=QMessageBox.StandardButton.Ok, defaultButton=QMessageBox.StandardButton.Ok):
        make_box(QMessageBox.Icon.Critical, parent, title, text, buttons, defaultButton)
        return QMessageBox.StandardButton.Ok

    QDialog.exec = fake_exec
    QMessageBox.question = staticmethod(question)
    QMessageBox.information = staticmethod(information)
    QMessageBox.warning = staticmethod(warning)
    QMessageBox.critical = staticmethod(critical)
    QFileDialog.getOpenFileName = staticmethod(lambda *args, **kwargs: ("", ""))
    QFileDialog.getOpenFileNames = staticmethod(lambda *args, **kwargs: ([], ""))
    QFileDialog.getSaveFileName = staticmethod(lambda *args, **kwargs: ("", ""))
    QFileDialog.getExistingDirectory = staticmethod(lambda *args, **kwargs: "")
    try:
        yield created
    finally:
        QDialog.exec = original_exec
        QMessageBox.question = original_question
        QMessageBox.information = original_information
        QMessageBox.warning = original_warning
        QMessageBox.critical = original_critical
        QFileDialog.getOpenFileName = original_open
        QFileDialog.getOpenFileNames = original_open_many
        QFileDialog.getSaveFileName = original_save
        QFileDialog.getExistingDirectory = original_directory


def capture_blocking_menu(recorder: ScreenRecorder, opener, name: str, title: str, how: str) -> None:
    """Photograph a menu opened through the blocking ``QMenu.exec()`` loop.

    ``QMenu.exec`` cannot be monkeypatched (PySide exposes it as a built-in
    instance method), so a timer fires inside the menu's own event loop,
    grabs the popup and closes it to let ``exec`` return.
    """
    app = recorder.app
    state = {"captured": False}

    def grab_menu() -> None:
        menus = [widget for widget in app.allWidgets() if isinstance(widget, QMenu) and widget.isVisible()]
        if not menus:
            return
        menu = menus[-1]
        try:
            recorder.save(menu, name, title, how, "QMenu")
            state["captured"] = True
        finally:
            menu.close()

    QTimer.singleShot(120, grab_menu)
    opener()
    settle(app)
    if not state["captured"]:
        raise RuntimeError(f"{name}: menu was not captured")


def capture_screen(
    recorder: ScreenRecorder,
    name: str,
    opener,
    *,
    title: str,
    how: str,
    configure=None,
) -> None:
    """Run ``opener``, capture the dialog(s) it creates, then close them.

    ``configure`` receives ``(primary_dialog, all_windows, created_windows)``
    and may capture additional tabs or nested dialogs itself.
    """
    app = recorder.app
    try:
        with patched_dialogs(app) as created:
            before_ids = {id(widget) for widget in app.allWidgets() if _is_window(widget)}
            opener()
            settle(app)
            windows = _visible_new_windows(app, before_ids, created)
            if not windows:
                raise RuntimeError(f"{name}: opener did not create a visible window")
            primary = windows[0]
            try:
                if configure is None:
                    recorder.save(primary, name, title, how)
                else:
                    configure(primary, windows, created)
            finally:
                for widget in reversed(_visible_new_windows(app, before_ids, created)):
                    _close_widget(widget)
                settle(app, 30)
    except Exception as exc:  # noqa: BLE001 - one broken screen must not stop the run
        recorder.fail(name, exc)


# --------------------------------------------------------------------------- #
# Capture groups                                                               #
# --------------------------------------------------------------------------- #
def capture_main(recorder: ScreenRecorder, window) -> None:
    app = recorder.app
    tabs = window.tabs
    for index in range(tabs.count()):
        tabs.setCurrentIndex(index)
        settle(app)
        label = tabs.tabText(index)
        recorder.save(
            window,
            f"main_{slug(label)}",
            f"Main window - {label} tab",
            f"`MainWindow.tabs.setCurrentIndex({index})` (`self.tabs`)",
            "MainWindow",
        )

    menu = window.btn_action_tools.menu()
    menu.popup(QPoint(80, 80))
    settle(app)
    recorder.save(
        menu,
        "main_queue_tools_menu",
        "Queue Tools menu",
        "`window.btn_action_tools.menu().popup(pos)` (`queueToolsButton`)",
        "QMenu",
    )
    menu.hide()
    settle(app)

    capture_blocking_menu(
        recorder,
        lambda: window.show_queue_context_menu(QPoint(40, 40)),
        "main_queue_context_menu",
        "Queue table context menu",
        "`window.show_queue_context_menu(QPoint(40, 40))` -> `QMenu.exec()`",
    )


def capture_help(recorder: ScreenRecorder, window) -> None:
    capture_screen(
        recorder,
        "help_center",
        window.open_help_center,
        title="Help Center dialog",
        how="`window.open_help_center()` (`open_help_center` in `UiShellMixin`)",
    )


def capture_management(recorder: ScreenRecorder, window) -> None:
    app = recorder.app

    def configure(dialog, windows, created) -> None:
        tabs = dialog.findChild(QTabWidget, "managementTabs")
        if tabs is None:
            raise RuntimeError("managementTabs not found")
        for index in range(tabs.count()):
            tabs.setCurrentIndex(index)
            settle(app)
            label = tabs.tabText(index)
            recorder.save(
                dialog,
                f"manage_{slug(label)}",
                f"Manage dialog - {label} tab",
                f"`window.open_management_center()` -> `managementTabs.setCurrentIndex({index})`",
                "QDialog (managementCenter)",
            )
        # The Accounts tab hangs a "Cache Tools" QMenu off a button. It is part
        # of the dialog UI, so photograph it too.
        seen_menus: set[int] = set()
        for button in dialog.findChildren(QPushButton):
            menu = button.menu()
            if menu is None or id(menu) in seen_menus or not menu.actions():
                continue
            seen_menus.add(id(menu))
            tabs.setCurrentIndex(tabs.count() - 1)
            settle(app)
            menu.popup(QPoint(70, 70))
            settle(app)
            recorder.save(
                menu,
                f"manage_menu_{slug(button.text() or 'menu')}",
                f"Manage dialog - {button.text() or 'menu'} menu",
                f"`window.open_management_center()` -> Accounts tab -> `{button.text() or 'button'}.menu().popup(pos)`",
                "QMenu",
            )
            menu.hide()

    capture_screen(
        recorder,
        "manage_center",
        window.open_management_center,
        title="Manage dialog",
        how="`window.open_management_center()` (`ManagementMixin`)",
        configure=configure,
    )


def capture_feature_hub(recorder: ScreenRecorder, window) -> None:
    app = recorder.app
    # The Feature Hub dialog is no longer built by the dashboard layout, and
    # its Compression page expects ``combo_part`` from the legacy shell. Add a
    # local stand-in so the defined pages can be photographed.
    if not hasattr(window, "combo_part"):
        part = QComboBox(window)
        part.addItems(["none", "2 GB", "4 GB", "8 GB"])
        window.combo_part = part

    def opener() -> None:
        window._build_feature_hub_dialog()
        window.feature_dialog.show()

    def configure(dialog, windows, created) -> None:
        for index in range(window.feature_stack.count()):
            window._show_feature_page(index)
            settle(app)
            label = (
                window.feature_nav_buttons[index].text()
                if index < len(window.feature_nav_buttons)
                else str(index)
            )
            recorder.save(
                dialog,
                f"feature_hub_{slug(label)}",
                f"Feature Hub - {label} page",
                f"`window._build_feature_hub_dialog()` then `window._show_feature_page({index})`",
                "QDialog (feature_dialog)",
            )

    capture_screen(
        recorder,
        "feature_hub",
        opener,
        title="Feature Hub dialog",
        how="`window._build_feature_hub_dialog()` + `window.feature_dialog.show()`",
        configure=configure,
    )


def capture_queue_tools(recorder: ScreenRecorder, window) -> None:
    app = recorder.app
    menu = window.btn_action_tools.menu()
    actions = menu.actions()

    def trigger(action) -> None:
        action.trigger()
        settle(app)

    capture_screen(
        recorder,
        "queue_tools_command_preview",
        lambda: trigger(actions[0]),
        title="Queue Tools - Preview queued commands",
        how="Queue Tools menu -> `Preview queued commands` -> `window.command_preview()`",
    )
    capture_screen(
        recorder,
        "queue_tools_dedupe_confirmation",
        lambda: trigger(actions[1]),
        title="Queue Tools - Remove exact duplicate jobs (confirmation)",
        how="Queue Tools menu -> `Remove exact duplicate jobs` -> `window.remove_exact_duplicates()`",
    )

    def configure(dialog, windows, created) -> None:
        tabs = dialog.findChild(QTabWidget)
        if tabs is None:
            raise RuntimeError("queue options tab widget not found")
        # The Options Catalog probes `gallery-dl --help` through QProcess; give
        # it a moment so the table is populated when possible.
        wait_for(
            app,
            lambda: any(
                table.rowCount() > 0
                for table in tabs.widget(0).findChildren(QTableWidget)
            ),
            4000,
        )
        for index in range(tabs.count()):
            tabs.setCurrentIndex(index)
            settle(app)
            label = tabs.tabText(index)
            recorder.save(
                dialog,
                f"queue_options_{slug(label)}",
                f"Queue options dialog - {label} tab",
                f"Queue Tools menu -> `Edit queue options and filters...` -> tab {index} ({label})",
                "QDialog (queueOptionsDialog)",
            )

    capture_screen(
        recorder,
        "queue_options",
        lambda: trigger(actions[2]),
        title="Queue options dialog",
        how="Queue Tools menu -> `Edit queue options and filters...` -> `window.open_queue_options()`",
        configure=configure,
    )


def capture_composer(recorder: ScreenRecorder, window, *, config_only: bool) -> None:
    app = recorder.app
    prefix = "config_builder" if config_only else "composer"
    title = "Config Builder" if config_only else "Add downloads"
    opener = window.open_config_builder if config_only else window.open_download_composer
    method = "window.open_config_builder()" if config_only else "window.open_download_composer()"

    def configure(dialog, windows, created) -> None:
        tabs = dialog.findChild(QTabWidget, "composerTabs")
        if tabs is None:
            raise RuntimeError("composerTabs not found")
        # The composer hides tabs that do not apply to the current mode. Force
        # them visible so every tab has a reference image.
        visible_before = {index: tabs.isTabVisible(index) for index in range(tabs.count())}
        for index in range(tabs.count()):
            tabs.setTabVisible(index, True)
        for index in range(tabs.count()):
            tabs.setCurrentIndex(index)
            settle(app)
            label = tabs.tabText(index)
            recorder.save(
                dialog,
                f"{prefix}_{slug(label)}",
                f"{title} - {label} tab",
                f"`{method}` -> `composerTabs.setCurrentIndex({index})`"
                + hidden_note(visible_before[index]),
                "QDialog (downloadComposerDialog/configBuilderDialog)",
            )
            if "Preview" in label:
                page = tabs.widget(index)
                preview_tabs = page.findChild(QTabWidget)
                if preview_tabs is None:
                    continue
                preview_visible = {
                    sub: preview_tabs.isTabVisible(sub) for sub in range(preview_tabs.count())
                }
                for sub_index in range(preview_tabs.count()):
                    preview_tabs.setTabVisible(sub_index, True)
                    preview_tabs.setCurrentIndex(sub_index)
                    settle(app)
                    sub_label = preview_tabs.tabText(sub_index)
                    recorder.save(
                        dialog,
                        f"{prefix}_preview_{slug(sub_label)}",
                        f"{title} - Preview / {sub_label}",
                        f"`{method}` -> Preview tab -> `previewTabs.setCurrentIndex({sub_index})`"
                        + hidden_note(preview_visible[sub_index]),
                        "QDialog (downloadComposerDialog/configBuilderDialog)",
                    )
        if not config_only:
            for index in range(tabs.count()):
                if tabs.widget(index).findChild(LinkBuilder) is not None:
                    tabs.setCurrentIndex(index)
                    settle(app)
                    builder = dialog.findChild(LinkBuilder)
                    if builder is not None:
                        recorder.save(
                            builder,
                            "composer_link_builder",
                            "Link Builder widget (inside Add downloads)",
                            "`open_download_composer()` -> Download tab -> `LinkBuilder` child widget",
                            "LinkBuilder",
                        )
                    break
        else:
            # ``--screen 66`` opens Config Builder at tab 0 with preview tab 0.
            tabs.setCurrentIndex(0)
            preview_page = tabs.widget(tabs.count() - 1)
            preview_tabs = preview_page.findChild(QTabWidget) if preview_page is not None else None
            if preview_tabs is not None:
                preview_tabs.setCurrentIndex(0)
            settle(app)
            recorder.save(
                dialog,
                "config_builder_start_here_preview",
                "Config Builder - Start here (preview 0)",
                f"`{method}` -> `composerTabs.setCurrentIndex(0)` -> `previewTabs.setCurrentIndex(0)` "
                "(parity target for `--screen 66`)",
                "QDialog (downloadComposerDialog/configBuilderDialog)",
            )

    capture_screen(
        recorder,
        prefix,
        opener,
        title=title,
        how=f"`{method}`",
        configure=configure,
    )


def capture_site_studio(recorder: ScreenRecorder, window) -> None:
    app = recorder.app

    def configure(dialog, windows, created) -> None:
        button = dialog.findChild(QPushButton, "configWebsiteSettingsButton")
        if button is None:
            raise RuntimeError("configWebsiteSettingsButton not found")
        button.click()
        settle(app)
        studio = None
        for widget in reversed(created):
            try:
                if widget.objectName() == "siteConfigStudio" and widget.isVisible():
                    studio = widget
                    break
            except RuntimeError:
                continue
        if studio is None:
            raise RuntimeError("siteConfigStudio dialog was not created")
        capture_studio_tabs(recorder, studio)

    capture_screen(
        recorder,
        "config_builder_site_studio",
        window.open_config_builder,
        title="Site Studio opened from Config Builder",
        how="`window.open_config_builder()` -> `Choose a website...` (`configWebsiteSettingsButton`)",
        configure=configure,
    )


def capture_studio_tabs(recorder: ScreenRecorder, studio: QDialog) -> None:
    app = recorder.app
    tabs = studio.findChild(QTabWidget, "siteConfigTabs")
    if tabs is None:
        raise RuntimeError("siteConfigTabs not found")

    tabs.setCurrentIndex(0)
    settle(app)
    recorder.save(
        studio,
        "site_studio_website_settings",
        "Site Studio - Website Settings (starter)",
        "`siteConfigStudioButton`/`configWebsiteSettingsButton` -> `siteConfigTabs` tab 0",
        "QDialog (siteConfigStudio)",
    )

    goal = studio.findChild(QComboBox, "siteOptionsGoal")
    if goal is not None:
        variants = (
            ("starter", "filter_editor", ContentFilterEditor, "ContentFilterEditor"),
            ("paths", "path_rules", PathRulesEditor, "PathRulesEditor"),
        )
        for goal_key, suffix, editor_type, editor_name in variants:
            index = goal.findData(goal_key)
            if index < 0:
                continue
            goal.setCurrentIndex(index)
            settle(app)
            page = tabs.widget(0)
            editor = page.findChild(editor_type)
            if editor is not None:
                _scroll_to_widget(editor)
                settle(app)
            recorder.save(
                studio,
                f"site_studio_website_settings_{suffix}",
                f"Site Studio - Website Settings ({goal_key}, {editor_name})",
                f"Website Settings tab -> `siteOptionsGoal.setCurrentIndex(findData({goal_key!r}))`",
                "QDialog (siteConfigStudio)",
            )

    for index in range(1, tabs.count()):
        tabs.setCurrentIndex(index)
        settle(app)
        label = tabs.tabText(index)
        recorder.save(
            studio,
            f"site_studio_{slug(label)}",
            f"Site Studio - {label} tab",
            f"Site Studio -> `siteConfigTabs.setCurrentIndex({index})`",
            "QDialog (siteConfigStudio)",
        )
        if label.lower().startswith("all gallery-dl"):
            page = tabs.widget(index)
            editor = page.findChild(StructuredConfigEditor)
            if editor is not None:
                _scroll_to_widget(editor)
                settle(app)
                recorder.save(
                    studio,
                    "site_studio_all_gallery_dl_settings_structured_editor",
                    "Site Studio - All gallery-dl settings (StructuredConfigEditor)",
                    "All gallery-dl settings tab -> scroll to `StructuredConfigEditor`",
                    "StructuredConfigEditor",
                )

    more_index = next(
        (i for i in range(tabs.count()) if "more tools" in tabs.tabText(i).lower()),
        -1,
    )
    if more_index >= 0:
        tabs.setCurrentIndex(more_index)
        settle(app)
        advanced = studio.findChild(QTabWidget, "siteConfigAdvancedTabs")
        if advanced is not None:
            advanced_visible = {
                index: advanced.isTabVisible(index) for index in range(advanced.count())
            }
            for index in range(advanced.count()):
                advanced.setTabVisible(index, True)
                advanced.setCurrentIndex(index)
                settle(app)
                label = advanced.tabText(index)
                recorder.save(
                    studio,
                    f"site_studio_more_tools_{slug(label)}",
                    f"Site Studio - More Tools / {label}",
                    f"More Tools tab -> `siteConfigAdvancedTabs.setCurrentIndex({index})`"
                    + hidden_note(advanced_visible[index]),
                    "QDialog (siteConfigStudio)",
                )


def capture_advanced_dialogs(recorder: ScreenRecorder, window) -> None:
    captures = (
        ("advanced_service_rate_policy", window.open_service_policy_editor, "Service Rate Policy dialog", "`window.open_service_policy_editor()`"),
        ("advanced_retry_strategy", window.open_retry_strategy_editor, "Retry Strategy dialog", "`window.open_retry_strategy_editor()`"),
        ("advanced_group_sort_queue", window.group_queue_dialog, "Group/Sort Queue dialog", "`window.group_queue_dialog()`"),
        ("advanced_dry_run_validator", window.dry_run_validator, "Dry-run Validator dialog", "`window.dry_run_validator()`"),
    )
    for name, opener, title, how in captures:
        capture_screen(recorder, name, opener, title=title, how=how)


def capture_report_dialogs(recorder: ScreenRecorder, window) -> None:
    captures = (
        ("report_log_analyzer", window.show_log_analyzer, "Log Analyzer dialog", "`window.show_log_analyzer()`"),
        ("report_dependency_helper", window.show_dependency_helper, "Dependency Helper dialog", "`window.show_dependency_helper()`"),
        ("report_archive_help", window.open_gallery_dl_archive_help, "gallery-dl Archive Help dialog", "`window.open_gallery_dl_archive_help()`"),
        ("report_audit_mode_message", window.toggle_audit_mode, "Audit Mode compact message", "`window.toggle_audit_mode()` -> `show_compact_message()`"),
        ("system_health_check", window.health_check, "Health Check dialog", "`window.health_check()` -> `show_scroll_message()`"),
        ("system_validate_config_confirmation", window.validate_config, "Validate Config confirmation", "`window.validate_config()` when the config file is missing -> `QMessageBox.question()`"),
    )
    for name, opener, title, how in captures:
        capture_screen(recorder, name, opener, title=title, how=how)


def capture_confirmations(recorder: ScreenRecorder, window) -> None:
    capture_screen(
        recorder,
        "confirm_clear_input",
        window.clear_input,
        title="Clear input confirmation",
        how="`window.clear_input()` with non-empty input -> `QMessageBox.question()`",
    )


# --------------------------------------------------------------------------- #
# Main                                                                         #
# --------------------------------------------------------------------------- #
def _resize_physical(window: QWidget, width: int, height: int) -> QSize:
    ratio = window.devicePixelRatioF() or 1.0
    window.resize(round(width / ratio), round(height / ratio))
    return QSize(width, height)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=OUT_DIR, help="screenshot output directory")
    parser.add_argument(
        "--only",
        default="",
        help="only run capture groups whose name contains this text (writes to a _only_<name> subfolder)",
    )
    parser.add_argument("--keep-sandbox", action="store_true", help="keep the temporary HOME/APPDATA profile")
    args = parser.parse_args(argv)

    out_dir = args.out.resolve()
    if args.only:
        # Debug runs must not clobber the complete reference set.
        out_dir = out_dir / f"_only_{slug(args.only)}"
    if out_dir.exists():
        for old in out_dir.glob("*.png"):
            old.unlink()
    out_dir.mkdir(parents=True, exist_ok=True)

    app, window = create_application([])
    recorder = ScreenRecorder(out_dir=out_dir, app=app)
    exit_code = 0
    try:
        window.set_theme("dark", persist=False)
        if window.help_language != "English":
            window.set_help_language("English")
        window.show()
        _resize_physical(window, TARGET_WIDTH, TARGET_HEIGHT)
        settle(app, 80)
        actual = window.grab().size()
        print(f"Main window grab: {actual.width()}x{actual.height()} (target {TARGET_WIDTH}x{TARGET_HEIGHT})")
        if (actual.width(), actual.height()) != (TARGET_WIDTH, TARGET_HEIGHT):
            raise RuntimeError(f"main window is {actual.width()}x{actual.height()}, expected {TARGET_WIDTH}x{TARGET_HEIGHT}")

        def selected(group: str) -> bool:
            return not args.only or args.only.lower() in group.lower()

        if selected("main"):
            capture_main(recorder, window)
        if selected("help"):
            capture_help(recorder, window)
        if selected("manage"):
            capture_management(recorder, window)
        if selected("feature"):
            capture_feature_hub(recorder, window)

        # Queue-oriented dialogs need real rows in the editor.
        window.txt_commands.setPlainText(SAMPLE_DATABASE)
        if not window._rebuild_from_text():
            raise RuntimeError("sample database could not be parsed")
        settle(app)
        if selected("queue"):
            capture_queue_tools(recorder, window)
        if selected("advanced"):
            capture_advanced_dialogs(recorder, window)
        if selected("reports"):
            capture_report_dialogs(recorder, window)
        if selected("confirm"):
            capture_confirmations(recorder, window)
        if selected("composer"):
            capture_composer(recorder, window, config_only=False)
        if selected("config"):
            capture_composer(recorder, window, config_only=True)
            capture_site_studio(recorder, window)

        if recorder.failures:
            exit_code = 1
    finally:
        try:
            window.close()
        except Exception:  # noqa: BLE001 - best-effort shutdown
            pass
        settle(app, 50)
        index_path = recorder.write_index()
        print(f"\nIndex: {index_path}")
        print(f"Screens saved: {len(recorder.entries)}  Failed: {len(recorder.failures)}")
        if args.keep_sandbox:
            print(f"Sandbox kept: {SANDBOX}")
        else:
            shutil.rmtree(SANDBOX, ignore_errors=True)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
