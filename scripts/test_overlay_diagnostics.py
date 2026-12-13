"""Exercise only a synthetic process and window inventory, never the desktop."""
import importlib.util
import pathlib
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "visibility", pathlib.Path(__file__).with_name("diagnose-overlay-visibility.py")
)
visibility = importlib.util.module_from_spec(spec)
spec.loader.exec_module(visibility)


class OverlayInventory(unittest.TestCase):
    def test_installed_and_portable_names_still_require_main_class_and_title(self):
        windows = {
            1: (10, "Tauri Window", "QuotaMaestro Settings"),
            2: (10, "Tauri Window", "Tray Menu"),
            3: (10, "Other Window", "QuotaMaestro"),
            4: (11, "Tauri Window", "QuotaMaestro"),
        }
        with patch.object(visibility, "_enum_windows", lambda: list(windows)), \
                patch.object(visibility, "_pid", lambda hwnd: windows[hwnd][0]), \
                patch.object(visibility, "_class", lambda hwnd: windows[hwnd][1]), \
                patch.object(visibility, "_title", lambda hwnd: windows[hwnd][2]), \
                patch.object(visibility.user32, "IsWindow", lambda hwnd: hwnd in windows):
            for name in ("codex-usage-overlay.exe", "QuotaMaestro.exe", "CodexUsageOverlay.exe"):
                with self.subTest(name=name):
                    names = {10: name, 11: "QuotaMaestro-updater.exe"}
                    self.assertEqual(visibility.find_overlay(names, 3),
                                     (None, {10}, ["QuotaMaestro Settings", "Tray Menu"]))
                    for title in ("QuotaMaestro", "Codex Usage Overlay"):
                        windows[5] = (10, "Tauri Window", title)
                        self.assertEqual(visibility.find_overlay(names, 1), (5, {10}, []))
                        self.assertEqual(visibility.find_overlay(names, 5), (5, {10}, []))
                        del windows[5]
            self.assertEqual(visibility.find_overlay({11: "QuotaMaestro-updater.exe"}), (None, set(), []))


if __name__ == "__main__":
    unittest.main()
