from __future__ import annotations

import asyncio
from collections import deque
from copy import deepcopy
from typing import Any, Callable, Iterable

from .models import ActivityEvent, BrandingInfo, DeviceRecord, FirmwarePackage, PackageCatalogEntry, utc_now


class StateStore:
    def __init__(self, *, settings: dict[str, Any] | None = None, branding: BrandingInfo | None = None) -> None:
        self._devices: dict[str, DeviceRecord] = {}
        self._logs: dict[str, deque[str]] = {}
        self._monitor_logs: dict[str, deque[str]] = {}
        self._activity: deque[ActivityEvent] = deque(maxlen=600)
        self._package: FirmwarePackage | None = None
        self._package_catalog: list[PackageCatalogEntry] = []
        self._branding = branding or BrandingInfo()
        self._settings: dict[str, Any] = settings or {}
        self._watcher_running = False
        self._health: dict[str, Any] = {
            "server_ok": True,
            "watcher_running": False,
            "active_jobs": 0,
            "queued_jobs": 0,
            "open_monitors": 0,
            "status": "starting",
        }
        self._lock = asyncio.Lock()
        self._listeners: set[asyncio.Queue[dict[str, Any]]] = set()

    async def subscribe(self) -> asyncio.Queue[dict[str, Any]]:
        queue: asyncio.Queue[dict[str, Any]] = asyncio.Queue(maxsize=300)
        async with self._lock:
            self._listeners.add(queue)
        await queue.put({"type": "snapshot", "data": await self.get_snapshot()})
        return queue

    async def unsubscribe(self, queue: asyncio.Queue[dict[str, Any]]) -> None:
        async with self._lock:
            self._listeners.discard(queue)

    async def _broadcast(self, payload: dict[str, Any]) -> None:
        async with self._lock:
            listeners = list(self._listeners)
        for queue in listeners:
            if queue.full():
                # Replace an obsolete backlog with the latest complete state.
                while not queue.empty():
                    queue.get_nowait()
                queue.put_nowait({"type": "snapshot", "data": await self.get_snapshot()})
            else:
                queue.put_nowait(payload)

    async def get_snapshot(self) -> dict[str, Any]:
        async with self._lock:
            devices = [deepcopy(device).to_dict() for device in self._devices.values()]
            devices.sort(key=lambda item: item["first_seen"], reverse=True)
            logs = {device_id: list(lines) for device_id, lines in self._logs.items()}
            monitor_logs = {device_id: list(lines) for device_id, lines in self._monitor_logs.items()}
            package = self._package.to_dict() if self._package else None
            package_catalog = [entry.to_dict() for entry in self._package_catalog]
            settings = deepcopy(self._settings)
            watcher_running = self._watcher_running
            activity = [event.to_dict() for event in self._activity]
            branding = self._branding.to_dict()
            health = deepcopy(self._health)
        return {
            "devices": devices,
            "logs": logs,
            "monitor_logs": monitor_logs,
            "activity": activity,
            "package": package,
            "package_catalog": package_catalog,
            "settings": settings,
            "branding": branding,
            "watcher_running": watcher_running,
            "health": health,
            "generated_at": utc_now().isoformat(),
        }

    async def set_branding(self, branding: BrandingInfo) -> None:
        async with self._lock:
            self._branding = branding
        await self._broadcast({"type": "branding", "data": branding.to_dict()})

    async def get_branding(self) -> BrandingInfo:
        async with self._lock:
            return deepcopy(self._branding)

    async def set_health(self, **updates: Any) -> dict[str, Any]:
        async with self._lock:
            previous = dict(self._health)
            self._health.update(updates)
            self._health["watcher_running"] = self._watcher_running
            self._health["status"] = self._derive_health_status(self._health)
            snapshot = deepcopy(self._health)
        if previous == snapshot:
            return snapshot
        await self._broadcast({"type": "health", "data": snapshot})
        return snapshot

    async def set_runtime_counts(self, *, active_jobs: int | None = None, queued_jobs: int | None = None, open_monitors: int | None = None) -> dict[str, Any]:
        updates: dict[str, Any] = {}
        if active_jobs is not None:
            updates["active_jobs"] = active_jobs
        if queued_jobs is not None:
            updates["queued_jobs"] = queued_jobs
        if open_monitors is not None:
            updates["open_monitors"] = open_monitors
        return await self.set_health(**updates)

    async def set_watcher_running(self, running: bool) -> None:
        async with self._lock:
            self._watcher_running = running
            self._health["watcher_running"] = running
            self._health["status"] = self._derive_health_status(self._health)
        await self._broadcast({"type": "watcher", "data": {"running": running}})
        await self._broadcast({"type": "health", "data": await self._health_snapshot()})

    async def _health_snapshot(self) -> dict[str, Any]:
        async with self._lock:
            return deepcopy(self._health)

    def _derive_health_status(self, payload: dict[str, Any]) -> str:
        if not payload.get("server_ok", True):
            return "error"
        if not payload.get("watcher_running", False):
            return "degraded"
        return "healthy"

    async def set_package_catalog(self, entries: Iterable[PackageCatalogEntry]) -> None:
        async with self._lock:
            self._package_catalog = list(entries)
        await self._broadcast({"type": "package_catalog", "data": [entry.to_dict() for entry in self._package_catalog]})

    async def get_package_catalog(self) -> list[PackageCatalogEntry]:
        async with self._lock:
            return deepcopy(self._package_catalog)

    async def set_package(self, package: FirmwarePackage | None) -> None:
        async with self._lock:
            self._package = package
            selected_name = package.display_name() if package else None
            selected_path = str(package.manifest_path) if package else None
            updated_devices = []
            for device in self._devices.values():
                if device.active or device.queued:
                    continue
                if package and device.status == "completed" and device.last_successful_firmware != package.fingerprint:
                    device.status = "ready" if device.connected else "disconnected"
                    device.progress = 0
                    device.message = "New firmware selected"
                elif device.selected_package == selected_name and device.selected_package_path == selected_path:
                    continue
                device.selected_package = selected_name
                device.selected_package_path = selected_path
                device.updated_at = utc_now()
                updated_devices.append(device.to_dict())
            payload = package.to_dict() if package else None
        await self._broadcast({"type": "package", "data": payload})
        for device in updated_devices:
            await self._broadcast({"type": "device", "data": device})
        if package is not None:
            await self.append_activity(
                category="package_select",
                message=f"Selected package {package.display_name()}",
                manifest_path=str(package.manifest_path),
                chip=package.chip or "auto",
            )

    async def get_package(self) -> FirmwarePackage | None:
        async with self._lock:
            return deepcopy(self._package) if self._package else None

    async def get_settings(self) -> dict[str, Any]:
        async with self._lock:
            return deepcopy(self._settings)

    async def update_settings(self, **updates: Any) -> dict[str, Any]:
        async with self._lock:
            self._settings.update({key: value for key, value in updates.items() if value is not None or key in updates})
            settings = deepcopy(self._settings)
        await self._broadcast({"type": "settings", "data": settings})
        return settings

    async def upsert_device(self, record: DeviceRecord) -> DeviceRecord:
        async with self._lock:
            previous = self._devices.get(record.id)
            previous_data = previous.to_dict() if previous else {}
            ignored = {"last_seen", "updated_at"}
            unchanged = previous is not None and all(
                value == previous_data[key]
                for key, value in record.to_dict().items() if key not in ignored
            )
            if unchanged:
                record.updated_at = previous.updated_at
            self._devices[record.id] = record
            stored = deepcopy(record)
        if unchanged:
            return stored
        await self._broadcast({"type": "device", "data": stored.to_dict()})
        return stored

    async def get_device(self, device_id: str) -> DeviceRecord | None:
        async with self._lock:
            device = self._devices.get(device_id)
            return deepcopy(device) if device else None

    async def list_devices(self) -> list[DeviceRecord]:
        async with self._lock:
            return [deepcopy(device) for device in self._devices.values()]

    async def mutate_device(self, device_id: str, **updates: Any) -> DeviceRecord | None:
        async with self._lock:
            device = self._devices.get(device_id)
            if device is None:
                return None
            if all(getattr(device, key) == value for key, value in updates.items()):
                return deepcopy(device)
            for key, value in updates.items():
                setattr(device, key, value)
            device.updated_at = utc_now()
            if updates.get("connected") is True:
                device.last_seen = utc_now()
            stored = deepcopy(device)
        await self._broadcast({"type": "device", "data": stored.to_dict()})
        return stored

    async def append_log(self, device_id: str, line: str) -> None:
        async with self._lock:
            log = self._logs.setdefault(device_id, deque(maxlen=500))
            log.append(line.rstrip())
            lines = list(log)
        await self._broadcast({"type": "log", "data": {"device_id": device_id, "lines": lines}})

    async def clear_logs(self, device_id: str) -> None:
        async with self._lock:
            self._logs[device_id] = deque(maxlen=500)
        await self._broadcast({"type": "log", "data": {"device_id": device_id, "lines": []}})

    async def append_monitor_line(self, device_id: str, line: str) -> None:
        async with self._lock:
            max_lines = int(self._settings.get("monitor_buffer_lines", 1200) or 1200)
            log = self._monitor_logs.setdefault(device_id, deque(maxlen=max_lines))
            log.append(line.rstrip("\r\n"))
            lines = list(log)
        await self._broadcast({"type": "monitor", "data": {"device_id": device_id, "lines": lines}})

    async def clear_monitor_logs(self, device_id: str) -> None:
        async with self._lock:
            max_lines = int(self._settings.get("monitor_buffer_lines", 1200) or 1200)
            self._monitor_logs[device_id] = deque(maxlen=max_lines)
        await self._broadcast({"type": "monitor", "data": {"device_id": device_id, "lines": []}})

    async def append_activity(
        self,
        category: str,
        message: str,
        *,
        level: str = "info",
        device_id: str | None = None,
        port: str | None = None,
        **data: Any,
    ) -> ActivityEvent:
        event = ActivityEvent(category=category, message=message, level=level, device_id=device_id, port=port, data=data)
        async with self._lock:
            self._activity.append(event)
            payload = event.to_dict()
        await self._broadcast({"type": "activity", "data": payload})
        return event

    async def clear_activity(self) -> None:
        async with self._lock:
            self._activity.clear()
        await self._broadcast({"type": "activity_reset", "data": []})

    async def remove_devices(self, predicate: Callable[[DeviceRecord], bool]) -> list[str]:
        async with self._lock:
            removed_ids = [device_id for device_id, device in self._devices.items() if predicate(device)]
            for device_id in removed_ids:
                self._devices.pop(device_id, None)
                self._logs.pop(device_id, None)
                self._monitor_logs.pop(device_id, None)
        if removed_ids:
            await self._broadcast({"type": "devices_removed", "data": {"device_ids": removed_ids}})
        return removed_ids

    async def clear_all_devices(self) -> list[str]:
        async with self._lock:
            removed_ids = list(self._devices.keys())
            self._devices.clear()
            self._logs.clear()
            self._monitor_logs.clear()
        await self._broadcast({"type": "devices_removed", "data": {"device_ids": removed_ids}})
        return removed_ids
