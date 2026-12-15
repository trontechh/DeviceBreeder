from __future__ import annotations

import asyncio
import logging
import re
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException, Request, UploadFile, WebSocket, WebSocketDisconnect
from fastapi.responses import FileResponse, JSONResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field, StrictBool

from .config import AppConfigStore
from .coordinator import DeviceBreederCoordinator
from .firmware import FirmwarePackageError, archive_firmware_package, load_firmware_package, scan_firmware_packages, validate_firmware_package
from .logging_utils import configure_logging
from .models import FirmwarePackage
from .package_import import import_package
from .platformio_package import PlatformioPackageRequest, create_package_from_platformio_project
from .serial_monitor import SerialMonitorManager
from .state import StateStore

logger = logging.getLogger(__name__)


class PackageLoadRequest(BaseModel):
    path: str = Field(..., description="Absolute or relative path to a firmware manifest JSON file")


class PackageScanRequest(BaseModel):
    scan_dir: str | None = Field(default=None, description="Directory to scan recursively for devicebreeder-package.json files")


class PackageValidationRequest(BaseModel):
    path: str


class PlatformioCreateRequest(BaseModel):
    project_dir: str
    environment: str | None = None
    name: str
    version: str | None = None
    output_dir: str | None = None
    chip: str | None = None
    baud_rate: int | None = Field(default=None, ge=1200, le=4000000)
    before: str | None = None
    after: str | None = None
    skip_flashed: StrictBool | None = None
    erase_all: StrictBool | None = None


class MonitorOpenRequest(BaseModel):
    baud_rate: int | None = Field(default=None, ge=1200, le=4000000)


class SettingsUpdateRequest(BaseModel):
    auto_flash: StrictBool | None = None
    max_parallel: int | None = Field(default=None, ge=1, le=64)
    poll_interval: float | None = Field(default=None, ge=0.25, le=10.0)
    baud_override: int | None = Field(default=None, ge=1200, le=4000000)
    skip_flashed_override: StrictBool | None = None
    erase_all_override: StrictBool | None = None
    package_scan_dir: str | None = None
    remember_last_package: bool | None = None
    logo_path: str | None = None
    favicon_path: str | None = None
    default_monitor_baud: int | None = Field(default=None, ge=1200, le=4000000)
    reopen_monitor_after_flash: bool | None = None
    monitor_buffer_lines: int | None = Field(default=None, ge=100, le=5000)


class DeviceActionResponse(BaseModel):
    ok: bool
    detail: str


def _safe_folder_name(name: str) -> str:
    candidate = re.sub(r"[^A-Za-z0-9._-]+", "-", name).strip("-.")
    return candidate or "firmware-package"


class DeviceBreederApplication:
    def __init__(self) -> None:
        configure_logging()
        self.project_root = Path.cwd()
        self.legacy_static_dir = Path(__file__).parent / "static"
        self.dist_static_dir = self.legacy_static_dir / "dist"
        self.static_dir = self.dist_static_dir if (self.dist_static_dir / "index.html").exists() else self.legacy_static_dir
        self.config_store = AppConfigStore()
        initial_settings = self.config_store.load_settings()
        branding = self.config_store.resolve_branding(initial_settings, search_roots=[self.project_root, Path(__file__).resolve().parents[1]])
        self.state = StateStore(settings=initial_settings, branding=branding)
        self.monitor_manager = SerialMonitorManager(self.state)
        self.coordinator = DeviceBreederCoordinator(self.state, self.monitor_manager)
        self._package_lock = asyncio.Lock()
        self.fastapi = self._build_app()

    def _build_app(self) -> FastAPI:
        app = FastAPI(title="DeviceBreeder", version="0.2.0")
        app.mount("/static", StaticFiles(directory=self.static_dir), name="static")

        @app.on_event("startup")
        async def _startup() -> None:
            await self.state.set_branding(self.config_store.resolve_branding(await self.state.get_settings(), search_roots=[self.project_root, Path(__file__).resolve().parents[1]]))
            await self._rescan_packages()
            await self._restore_last_package()
            await self.coordinator.start()

        @app.on_event("shutdown")
        async def _shutdown() -> None:
            await self.coordinator.stop()
            await self.monitor_manager.shutdown()

        @app.get("/")
        async def index() -> FileResponse:
            return FileResponse(self.static_dir / "index.html")

        @app.get("/api/state")
        async def get_state() -> dict[str, Any]:
            return await self.state.get_snapshot()

        @app.get("/api/branding/logo")
        async def get_branding_logo() -> FileResponse:
            branding = await self.state.get_branding()
            logo_path = branding.logo_path
            if logo_path is None or not logo_path.exists():
                raise HTTPException(status_code=404, detail="Logo not configured")
            return FileResponse(logo_path)

        @app.get("/api/branding/favicon")
        async def get_branding_favicon() -> FileResponse:
            branding = await self.state.get_branding()
            favicon_path = branding.favicon_path
            if favicon_path is None or not favicon_path.exists():
                raise HTTPException(status_code=404, detail="Favicon not configured")
            return FileResponse(favicon_path)

        @app.get("/favicon.ico")
        async def get_favicon() -> FileResponse:
            branding = await self.state.get_branding()
            favicon_path = branding.favicon_path
            if favicon_path is None or not favicon_path.exists():
                raise HTTPException(status_code=404, detail="Favicon not configured")
            return FileResponse(favicon_path)

        @app.get("/api/packages")
        async def get_packages() -> dict[str, Any]:
            entries = [entry.to_dict() for entry in await self.state.get_package_catalog()]
            return {"ok": True, "packages": entries}

        @app.post("/api/packages/scan")
        async def scan_packages(request: PackageScanRequest) -> dict[str, Any]:
            async with self._package_lock:
                if request.scan_dir:
                    settings = await self.state.update_settings(package_scan_dir=self._library_dir(request.scan_dir))
                    self.config_store.save_settings(settings)
                entries = await self._rescan_packages()
                return {"ok": True, "packages": [entry.to_dict() for entry in entries]}

        @app.post("/api/packages/import")
        async def import_firmware(request: Request, files: list[UploadFile]) -> dict[str, Any]:
            if request.headers.get("sec-fetch-site") == "cross-site":
                raise HTTPException(status_code=403, detail="Import firmware from the local dashboard.")
            async with self._package_lock:
                await self._require_idle()
                settings = await self.state.update_settings(auto_flash=False)
                library = Path(settings.get("package_scan_dir") or self.project_root)
                try:
                    package, created = await asyncio.to_thread(
                        import_package, [(file.filename or "", file.file) for file in files], library,
                    )
                except FirmwarePackageError as exc:
                    await self.state.append_activity("package_import", str(exc), level="error")
                    raise HTTPException(status_code=400, detail=str(exc)) from exc
                await self._require_idle()
                await self._activate_package(package)
                await self._rescan_packages()
                status = "Imported and selected" if created else "Selected existing package"
                message = f"{status} — {package.display_name()}"
                await self.state.append_activity("package_import", message, manifest_path=str(package.manifest_path))
                return {"ok": True, "created": created, "package": package.to_dict(), "detail": message}

        @app.post("/api/packages/validate")
        async def validate_package(request: PackageValidationRequest) -> dict[str, Any]:
            validation = validate_firmware_package(request.path)
            logger.info(
                "validated package",
                extra={
                    "event": "package_validate",
                    "manifest_path": str(validation.manifest_path),
                    "ok": validation.ok,
                    "errors": len(validation.errors),
                    "warnings": len(validation.warnings),
                },
            )
            await self.state.append_activity(
                "package_validate",
                f"Validated package {validation.manifest_path.name}",
                level="info" if validation.ok else "warning",
                manifest_path=str(validation.manifest_path),
                ok=validation.ok,
                errors=validation.errors,
            )
            return {"ok": validation.ok, "validation": validation.to_dict()}

        @app.post("/api/packages/delete")
        async def delete_package(request: PackageLoadRequest) -> dict[str, Any]:
            return await self._delete_package(request.path)

        @app.post("/api/packages/create-platformio")
        async def create_platformio_package(request: PlatformioCreateRequest) -> dict[str, Any]:
            async with self._package_lock:
                await self._require_idle()
                return await create_in_library(request)

        async def create_in_library(request: PlatformioCreateRequest) -> dict[str, Any]:
            settings = await self.state.get_settings()
            library = Path(settings.get("package_scan_dir") or self.project_root)
            resolved_output_dir = Path(request.output_dir).expanduser() if request.output_dir else library / _safe_folder_name(request.name)
            resolved_environment = (request.environment or "").strip() or None
            try:
                result = await asyncio.to_thread(
                    create_package_from_platformio_project,
                    PlatformioPackageRequest(
                        project_dir=Path(request.project_dir),
                        environment=resolved_environment,
                        name=request.name,
                        version=request.version,
                        output_dir=resolved_output_dir,
                        chip=request.chip,
                        baud_rate=request.baud_rate,
                        before=request.before,
                        after=request.after,
                        skip_flashed=request.skip_flashed,
                        erase_all=request.erase_all,
                    )
                )
            except (ValueError, OSError) as exc:
                await self.state.append_activity(
                    "package_create",
                    str(exc),
                    level="error",
                    project_dir=request.project_dir,
                    environment=resolved_environment or "auto",
                    output_dir=str(resolved_output_dir),
                )
                raise HTTPException(status_code=400, detail=str(exc)) from exc

            await self._rescan_packages()
            await self.state.append_activity(
                "package_create",
                f"Created package {request.name}",
                project_dir=request.project_dir,
                environment=resolved_environment or "auto",
                output_dir=str(result.manifest_path.parent),
                manifest_path=str(result.manifest_path),
                source=result.discovery_source,
            )
            return {"ok": True, "manifest_path": str(result.manifest_path), "package": result.package, "source": result.discovery_source}

        @app.post("/api/package/load")
        async def load_package(request: PackageLoadRequest) -> dict[str, Any]:
            package = await self._select_package(request.path)
            return {"ok": True, "package": package.to_dict()}

        @app.post("/api/package/select")
        async def select_package(request: PackageLoadRequest) -> dict[str, Any]:
            package = await self._select_package(request.path)
            return {"ok": True, "package": package.to_dict()}

        @app.post("/api/settings")
        async def update_settings(request: SettingsUpdateRequest) -> dict[str, Any]:
            updates = request.model_dump(exclude_unset=True)
            async with self._package_lock:
                if "package_scan_dir" in updates:
                    updates["package_scan_dir"] = self._library_dir(updates["package_scan_dir"] or str(self.project_root))
                settings = await self.state.update_settings(**updates)
                self.config_store.save_settings(settings)
                self.coordinator.notify_capacity_change()
                if "logo_path" in updates or "favicon_path" in updates:
                    await self.state.set_branding(self.config_store.resolve_branding(settings, search_roots=[self.project_root, Path(__file__).resolve().parents[1]]))
                if "package_scan_dir" in updates:
                    await self._rescan_packages()
                return {"ok": True, "settings": settings}

        @app.post("/api/devices/{device_id}/flash", response_model=DeviceActionResponse)
        async def flash_device(device_id: str) -> DeviceActionResponse:
            device = await self.state.get_device(device_id)
            if device is None:
                raise HTTPException(status_code=404, detail="Device not found")
            async with self._package_lock:
                queued = await self.coordinator.enqueue_device(device_id, force=True)
            if not queued:
                return DeviceActionResponse(ok=False, detail="Device is already queued, active, disconnected, or no package is loaded")
            return DeviceActionResponse(ok=True, detail="Device queued for flashing")

        @app.post("/api/devices/{device_id}/stop", response_model=DeviceActionResponse)
        async def stop_flash(device_id: str) -> DeviceActionResponse:
            device = await self.state.get_device(device_id)
            if device is None:
                raise HTTPException(status_code=404, detail="Device not found")
            stopped = await self.coordinator.cancel_device(device_id)
            return DeviceActionResponse(ok=stopped, detail="Flash job cancelled" if stopped else "No active flash job for device")

        @app.post("/api/devices/{device_id}/logs/clear", response_model=DeviceActionResponse)
        async def clear_device_log(device_id: str) -> DeviceActionResponse:
            await self.state.clear_logs(device_id)
            return DeviceActionResponse(ok=True, detail="Device activity log cleared")

        @app.post("/api/devices/{device_id}/monitor/open", response_model=DeviceActionResponse)
        async def open_serial_monitor(device_id: str, request: MonitorOpenRequest) -> DeviceActionResponse:
            device = await self.state.get_device(device_id)
            if device is None:
                raise HTTPException(status_code=404, detail="Device not found")
            if device.active or device.queued:
                return DeviceActionResponse(ok=False, detail="Cannot open serial monitor while device is queued or flashing")
            settings = await self.state.get_settings()
            baud_rate = request.baud_rate or int(settings.get("default_monitor_baud", 115200))
            result = await self.monitor_manager.open_for_device(device, baud_rate=baud_rate)
            return DeviceActionResponse(ok=bool(result["ok"]), detail=str(result["detail"]))

        @app.post("/api/devices/{device_id}/monitor/close", response_model=DeviceActionResponse)
        async def close_serial_monitor(device_id: str) -> DeviceActionResponse:
            result = await self.monitor_manager.close_for_device(device_id)
            return DeviceActionResponse(ok=bool(result["ok"]), detail=str(result["detail"]))

        @app.post("/api/devices/{device_id}/monitor/clear", response_model=DeviceActionResponse)
        async def clear_serial_monitor(device_id: str) -> DeviceActionResponse:
            await self.monitor_manager.clear_buffer(device_id)
            return DeviceActionResponse(ok=True, detail="Serial monitor buffer cleared")

        @app.post("/api/devices/flash-all", response_model=DeviceActionResponse)
        async def flash_all() -> DeviceActionResponse:
            async with self._package_lock:
                count = await self.coordinator.enqueue_all_connected()
            return DeviceActionResponse(ok=True, detail=f"Queued {count} ready device(s)")

        @app.post("/api/devices/retry-failed", response_model=DeviceActionResponse)
        async def retry_failed() -> DeviceActionResponse:
            async with self._package_lock:
                count = await self.coordinator.enqueue_failed_devices()
            return DeviceActionResponse(ok=True, detail=f"Queued {count} failed device(s)")

        @app.post("/api/devices/refresh", response_model=DeviceActionResponse)
        async def refresh_devices() -> DeviceActionResponse:
            await self.coordinator.refresh_scan()
            return DeviceActionResponse(ok=True, detail="USB scan refreshed")

        @app.post("/api/devices/clear-completed", response_model=DeviceActionResponse)
        async def clear_completed_devices() -> DeviceActionResponse:
            removed = await self.state.remove_devices(lambda device: device.status == "completed" and not device.active)
            await self.state.append_activity("device_clear", f"Cleared {len(removed)} completed device(s)")
            return DeviceActionResponse(ok=True, detail=f"Cleared {len(removed)} completed device(s)")

        @app.post("/api/devices/remove-disconnected", response_model=DeviceActionResponse)
        async def remove_disconnected_devices() -> DeviceActionResponse:
            removed = await self.state.remove_devices(lambda device: not device.connected and not device.active)
            await self.state.append_activity("device_clear", f"Removed {len(removed)} disconnected device(s)")
            return DeviceActionResponse(ok=True, detail=f"Removed {len(removed)} disconnected device(s)")

        @app.post("/api/devices/clear-all", response_model=DeviceActionResponse)
        async def clear_all_devices() -> DeviceActionResponse:
            await self.state.update_settings(auto_flash=False)
            removed = await self.coordinator.clear_devices()
            await self.state.append_activity("device_clear", f"Cleared all device state ({len(removed)} device(s))")
            return DeviceActionResponse(ok=True, detail=f"Cleared all device state ({len(removed)} device(s))")

        @app.post("/api/watcher/start", response_model=DeviceActionResponse)
        async def start_watcher() -> DeviceActionResponse:
            await self.coordinator.start()
            return DeviceActionResponse(ok=True, detail="Watcher started")

        @app.post("/api/watcher/stop", response_model=DeviceActionResponse)
        async def stop_watcher() -> DeviceActionResponse:
            await self.coordinator.stop()
            return DeviceActionResponse(ok=True, detail="Watcher stopped")

        @app.websocket("/ws")
        async def websocket_endpoint(websocket: WebSocket) -> None:
            await websocket.accept()
            queue = await self.state.subscribe()
            try:
                while True:
                    try:
                        payload = await asyncio.wait_for(queue.get(), timeout=15)
                    except asyncio.TimeoutError:
                        payload = {"type": "heartbeat"}
                    await websocket.send_json(payload)
            except (WebSocketDisconnect, OSError):
                pass
            finally:
                await self.state.unsubscribe(queue)

        @app.exception_handler(Exception)
        async def generic_exception_handler(_, exc: Exception) -> JSONResponse:
            logger.exception("unhandled application error")
            return JSONResponse(status_code=500, content={"ok": False, "detail": str(exc)})

        return app

    async def _restore_last_package(self) -> None:
        settings = await self.state.get_settings()
        last_package = settings.get("last_package_path")
        if not settings.get("remember_last_package", True) or not last_package:
            return
        try:
            await self._select_package(str(last_package), rescan=False)
        except Exception as exc:
            await self.state.append_activity("package_restore", f"Unable to restore last package: {exc}", level="warning", manifest_path=str(last_package))

    @staticmethod
    def _library_dir(path: str) -> str:
        directory = Path(path).expanduser().resolve()
        if not directory.is_dir():
            raise HTTPException(status_code=400, detail="Choose an existing library folder. Use Import ZIP for archives.")
        return str(directory)

    async def _require_idle(self) -> None:
        if await self.coordinator.has_pending_jobs():
            raise HTTPException(status_code=409, detail="Wait for queued and active flashes to finish before changing firmware.")

    async def _rescan_packages(self, scan_dir: str | None = None) -> list[Any]:
        settings = await self.state.get_settings()
        target_dir = Path(scan_dir or settings.get("package_scan_dir") or self.project_root).expanduser().resolve()
        try:
            entries = await asyncio.to_thread(scan_firmware_packages, target_dir)
        except FirmwarePackageError as exc:
            await self.state.set_package_catalog([])
            await self.state.append_activity("package_scan", str(exc), level="error", scan_dir=str(target_dir))
            return []
        await self.state.set_package_catalog(entries)
        logger.info(
            "package scan completed",
            extra={"event": "package_scan", "scan_dir": str(target_dir), "count": len(entries)},
        )
        await self.state.append_activity("package_scan", f"Found {len(entries)} package(s)", scan_dir=str(target_dir), count=len(entries))
        return entries

    async def _select_package(self, path: str, *, rescan: bool = True):
        async with self._package_lock:
            return await self._select_package_locked(path, rescan=rescan)

    async def _delete_package(self, path: str) -> dict[str, Any]:
        async with self._package_lock:
            manifest = Path(path).expanduser().resolve()
            catalog = await self.state.get_package_catalog()
            if not any(entry.manifest_path.resolve() == manifest for entry in catalog):
                raise HTTPException(status_code=404, detail="Firmware is not in the current library")
            selected = await self.state.get_package()
            if await self.coordinator.has_pending_jobs():
                raise HTTPException(status_code=409, detail="Wait for queued and active flash jobs to finish before deleting firmware")
            try:
                recovery = archive_firmware_package(manifest, catalog)
            except (FirmwarePackageError, OSError) as exc:
                raise HTTPException(status_code=400, detail=str(exc)) from exc
            if selected and selected.manifest_path.resolve() == manifest:
                await self.state.set_package(None)
            settings = await self.state.get_settings()
            if settings.get("last_package_path") and Path(settings["last_package_path"]).expanduser().resolve() == manifest:
                await self.state.update_settings(last_package_path=None)
                self.config_store.save_settings(await self.state.get_settings())
            await self._rescan_packages()
            await self.state.append_activity("package_delete", f"Deleted firmware {manifest.parent.name}", manifest_path=str(manifest), recovery_path=str(recovery))
            return {"ok": True, "detail": "Firmware deleted from library. Recovery files: " + str(recovery), "recovery_path": str(recovery)}

    async def _select_package_locked(self, path: str, *, rescan: bool = True):
        try:
            package = await asyncio.to_thread(load_firmware_package, path)
            await self._require_idle()
        except (OSError, FirmwarePackageError) as exc:
            await self.state.append_activity("package_select", str(exc), level="error", manifest_path=str(path))
            raise HTTPException(status_code=400, detail=str(exc)) from exc

        await self._activate_package(package)
        if rescan:
            await self._rescan_packages()
        return package

    async def _activate_package(self, package: FirmwarePackage) -> None:
        # A file selection never grants permission to write or erase a board.
        settings = await self.state.get_settings()
        settings.update(auto_flash=False, erase_all_override=None, last_package_path=str(package.manifest_path))
        self.config_store.save_settings(settings)
        await self.state.update_settings(**settings)
        await self.state.set_package(package)
        logger.info(
            "selected package",
            extra={"event": "package_select", "manifest_path": str(package.manifest_path), "package_name": package.name, "version": package.version},
        )


def create_app() -> FastAPI:
    return DeviceBreederApplication().fastapi
