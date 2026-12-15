from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


def utc_now() -> datetime:
    return datetime.now(timezone.utc)


@dataclass(slots=True)
class FirmwarePart:
    address: str
    file: Path

    def to_dict(self, base_dir: Path | None = None) -> dict[str, str]:
        file_value = self.file
        if base_dir is not None:
            try:
                file_value = self.file.relative_to(base_dir)
            except ValueError:
                pass
        return {"address": self.address, "file": str(file_value)}


@dataclass(slots=True)
class PackageValidationResult:
    manifest_path: Path
    ok: bool
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    parts: list[FirmwarePart] = field(default_factory=list)
    metadata: dict[str, Any] = field(default_factory=dict)
    merged_file: FirmwarePart | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "manifest_path": str(self.manifest_path),
            "ok": self.ok,
            "errors": list(self.errors),
            "warnings": list(self.warnings),
            "parts": [part.to_dict(self.manifest_path.parent) for part in self.parts],
            "metadata": dict(self.metadata),
        }


@dataclass(slots=True)
class PackageCatalogEntry:
    manifest_path: Path
    name: str
    version: str | None
    chip: str | None
    ok: bool
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    parts: list[FirmwarePart] = field(default_factory=list)
    fingerprint: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "manifest_path": str(self.manifest_path),
            "folder_path": str(self.manifest_path.parent),
            "name": self.name,
            "version": self.version,
            "chip": self.chip or "auto",
            "ok": self.ok,
            "errors": list(self.errors),
            "warnings": list(self.warnings),
            "parts": [part.to_dict(self.manifest_path.parent) for part in self.parts],
            "fingerprint": self.fingerprint,
        }


@dataclass(slots=True)
class BrandingInfo:
    company_name: str = "DeviceBreeder"
    app_name: str = "DeviceBreeder"
    configured_logo_path: Path | None = None
    detected_logo_path: Path | None = None
    configured_favicon_path: Path | None = None
    detected_favicon_path: Path | None = None

    @property
    def logo_path(self) -> Path | None:
        return self.configured_logo_path or self.detected_logo_path

    @property
    def favicon_path(self) -> Path | None:
        return self.configured_favicon_path or self.detected_favicon_path

    def to_dict(self) -> dict[str, Any]:
        logo_path = self.logo_path
        favicon_path = self.favicon_path
        def asset_version(path: Path | None) -> str:
            if path is None:
                return ""
            try:
                return f"{path}:{path.stat().st_mtime_ns}"
            except OSError:
                return ""
        return {
            "company_name": self.company_name,
            "app_name": self.app_name,
            "has_logo": logo_path is not None and logo_path.exists(),
            "logo_path": str(logo_path) if logo_path else None,
            "has_favicon": favicon_path is not None and favicon_path.exists(),
            "favicon_path": str(favicon_path) if favicon_path else None,
            "logo_version": asset_version(logo_path),
            "favicon_version": asset_version(favicon_path),
        }


@dataclass(slots=True)
class ActivityEvent:
    category: str
    message: str
    level: str = "info"
    timestamp: datetime = field(default_factory=utc_now)
    device_id: str | None = None
    port: str | None = None
    data: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "timestamp": self.timestamp.isoformat(),
            "category": self.category,
            "message": self.message,
            "level": self.level,
            "device_id": self.device_id,
            "port": self.port,
            "data": dict(self.data),
        }


@dataclass(slots=True)
class FirmwarePackage:
    manifest_path: Path
    name: str
    version: str | None
    chip: str | None
    baud_rate: int
    before: str
    after: str
    erase_all: bool
    skip_flashed: bool
    extra_esptool_args: list[str]
    parts: list[FirmwarePart] = field(default_factory=list)
    merged_file: FirmwarePart | None = None
    fingerprint: str = ""
    application_only: bool = False
    validation_errors: list[str] = field(default_factory=list)
    validation_warnings: list[str] = field(default_factory=list)
    source_environment: str | None = None
    source_project_dir: Path | None = None

    @property
    def base_dir(self) -> Path:
        return self.manifest_path.parent

    def display_name(self) -> str:
        if self.version:
            return f"{self.name} ({self.version})"
        return self.name

    def to_catalog_entry(self) -> PackageCatalogEntry:
        return PackageCatalogEntry(
            manifest_path=self.manifest_path,
            name=self.name,
            version=self.version,
            chip=self.chip,
            ok=not self.validation_errors,
            errors=list(self.validation_errors),
            warnings=list(self.validation_warnings),
            parts=list(self.parts if self.parts else ([self.merged_file] if self.merged_file else [])),
            fingerprint=self.fingerprint,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "manifest_path": str(self.manifest_path),
            "base_dir": str(self.base_dir),
            "name": self.name,
            "version": self.version,
            "chip": self.chip or "auto",
            "baud_rate": self.baud_rate,
            "before": self.before,
            "after": self.after,
            "application_only": self.application_only,
            "erase_all": self.erase_all,
            "skip_flashed": self.skip_flashed,
            "extra_esptool_args": list(self.extra_esptool_args),
            "parts": [part.to_dict(self.base_dir) for part in self.parts],
            "merged_file": self.merged_file.to_dict(self.base_dir) if self.merged_file else None,
            "fingerprint": self.fingerprint,
            "validation_errors": list(self.validation_errors),
            "validation_warnings": list(self.validation_warnings),
            "source_environment": self.source_environment,
            "source_project_dir": str(self.source_project_dir) if self.source_project_dir else None,
        }


@dataclass(slots=True)
class DeviceRecord:
    id: str
    port: str
    description: str
    hwid: str
    manufacturer: str | None = None
    product: str | None = None
    serial_number: str | None = None
    location: str | None = None
    vid: int | None = None
    pid: int | None = None
    chip: str | None = None
    mac: str | None = None
    status: str = "detected"
    progress: int = 0
    message: str = "Device detected"
    last_error: str | None = None
    connected: bool = True
    first_seen: datetime = field(default_factory=utc_now)
    last_seen: datetime = field(default_factory=utc_now)
    updated_at: datetime = field(default_factory=utc_now)
    attempts: int = 0
    last_successful_firmware: str | None = None
    last_flash_result: str | None = None
    last_flash_at: datetime | None = None
    selected_package: str | None = None
    selected_package_path: str | None = None
    queued: bool = False
    active: bool = False
    monitor_open: bool = False
    monitor_baud: int | None = None
    monitor_requested_reopen: bool = False

    def apply_port_metadata(
        self,
        *,
        port: str,
        description: str,
        hwid: str,
        manufacturer: str | None,
        product: str | None,
        serial_number: str | None,
        location: str | None,
        vid: int | None,
        pid: int | None,
    ) -> None:
        self.port = port
        self.description = description
        self.hwid = hwid
        self.manufacturer = manufacturer
        self.product = product
        self.serial_number = serial_number
        self.location = location
        self.vid = vid
        self.pid = pid
        self.connected = True
        self.last_seen = utc_now()
        self.updated_at = utc_now()

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "port": self.port,
            "description": self.description,
            "hwid": self.hwid,
            "manufacturer": self.manufacturer,
            "product": self.product,
            "serial_number": self.serial_number,
            "location": self.location,
            "vid": self.vid,
            "pid": self.pid,
            "chip": self.chip,
            "mac": self.mac,
            "status": self.status,
            "progress": self.progress,
            "message": self.message,
            "last_error": self.last_error,
            "connected": self.connected,
            "first_seen": self.first_seen.isoformat(),
            "last_seen": self.last_seen.isoformat(),
            "updated_at": self.updated_at.isoformat(),
            "attempts": self.attempts,
            "last_successful_firmware": self.last_successful_firmware,
            "last_flash_result": self.last_flash_result,
            "last_flash_at": self.last_flash_at.isoformat() if self.last_flash_at else None,
            "selected_package": self.selected_package,
            "selected_package_path": self.selected_package_path,
            "queued": self.queued,
            "active": self.active,
            "monitor_open": self.monitor_open,
            "monitor_baud": self.monitor_baud,
        }
