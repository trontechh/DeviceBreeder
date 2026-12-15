from __future__ import annotations

import json
import os
import sys
from pathlib import Path
from typing import Any

from .models import BrandingInfo

DEFAULT_COMPANY_NAME = "DeviceBreeder"
DEFAULT_APP_NAME = "DeviceBreeder"

DEFAULT_SETTINGS: dict[str, Any] = {
    "auto_flash": False,
    "max_parallel": 4,
    "poll_interval": 1.0,
    "baud_override": None,
    "skip_flashed_override": None,
    "erase_all_override": None,
    "package_scan_dir": str(Path.cwd()),
    "last_package_path": None,
    "remember_last_package": True,
    "logo_path": None,
    "favicon_path": None,
    "default_monitor_baud": 115200,
    "reopen_monitor_after_flash": False,
    "monitor_buffer_lines": 1200,
}

def _default_config_dir() -> Path:
    appdata = os.getenv("APPDATA")
    if appdata:
        return Path(appdata) / DEFAULT_APP_NAME
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / DEFAULT_APP_NAME
    xdg_config_home = os.getenv("XDG_CONFIG_HOME")
    if xdg_config_home:
        return Path(xdg_config_home) / DEFAULT_APP_NAME.lower()
    return Path.home() / ".config" / DEFAULT_APP_NAME.lower()


class AppConfigStore:
    def __init__(self, path: Path | None = None) -> None:
        self.path = path or (_default_config_dir() / "settings.json")

    def load_settings(self) -> dict[str, Any]:
        if not self.path.exists():
            return dict(DEFAULT_SETTINGS)
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
        except Exception:
            return dict(DEFAULT_SETTINGS)
        if not isinstance(raw, dict):
            return dict(DEFAULT_SETTINGS)
        settings = dict(DEFAULT_SETTINGS)
        settings.update(raw)
        # Automatic writes must be armed explicitly after each server restart.
        settings["auto_flash"] = False
        for key in ("erase_all_override", "skip_flashed_override"):
            if not isinstance(settings.get(key), bool):
                settings[key] = None
        return settings

    def save_settings(self, settings: dict[str, Any]) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps({**settings, "auto_flash": False}, indent=2, sort_keys=True), encoding="utf-8")

    def resolve_branding(self, settings: dict[str, Any], *, search_roots: list[Path] | None = None) -> BrandingInfo:
        search_roots = search_roots or [Path.cwd(), Path(__file__).resolve().parents[1]]
        configured_logo = self._resolve_configured_asset(settings.get("logo_path"), search_roots)
        configured_favicon = self._resolve_configured_asset(settings.get("favicon_path"), search_roots)
        bundled_icon = Path(__file__).resolve().parents[1] / "favicon.ico"
        return BrandingInfo(
            company_name=DEFAULT_COMPANY_NAME,
            app_name=DEFAULT_APP_NAME,
            configured_logo_path=configured_logo,
            configured_favicon_path=configured_favicon,
            detected_favicon_path=bundled_icon if configured_favicon is None and bundled_icon.is_file() else None,
        )

    def _resolve_configured_asset(self, raw_path: Any, search_roots: list[Path]) -> Path | None:
        if not raw_path:
            return None
        path = Path(str(raw_path)).expanduser()
        if path.is_absolute() and path.exists():
            return path.resolve()
        for root in search_roots:
            candidate = (root / path).resolve()
            if candidate.exists():
                return candidate
        return None
