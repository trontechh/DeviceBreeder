from __future__ import annotations

import asyncio
import contextlib
import hashlib
import logging
import re
from pathlib import Path
from typing import Iterable

from serial.tools import list_ports
from serial.tools.list_ports_common import ListPortInfo

from .firmware import build_esptool_command, build_probe_command, chips_compatible, normalize_chip_name
from .models import DeviceRecord, utc_now
from .serial_monitor import SerialMonitorManager
from .state import StateStore

logger = logging.getLogger(__name__)

PERCENT_RE = re.compile(r"\((\d+)\s?%\)")
MAC_RE = re.compile(r"([0-9A-Fa-f]{2}(?::[0-9A-Fa-f]{2}){5})")
CHIP_RE = re.compile(r"(?:Chip type:|Chip is|Detecting chip type\.\.\.)\s*(.+)$")
IGNORED_PORTS = {"/dev/ttyS0"}


class DeviceBreederCoordinator:
    def __init__(self, state: StateStore, monitor_manager: SerialMonitorManager) -> None:
        self.state = state
        self.monitor_manager = monitor_manager
        self._watcher_task: asyncio.Task[None] | None = None
        self._dispatcher_task: asyncio.Task[None] | None = None
        self._pending: asyncio.Queue[str] = asyncio.Queue()
        self._queued_ids: set[str] = set()
        self._cancelled_ids: set[str] = set()
        self._active_jobs: dict[str, asyncio.Task[None]] = {}
        self._active_processes: dict[str, asyncio.subprocess.Process] = {}
        self._lock = asyncio.Lock()

    async def start(self) -> None:
        if self._watcher_task and not self._watcher_task.done():
            return
        self._watcher_task = asyncio.create_task(self._watch_loop(), name="devicebreeder-watcher")
        self._dispatcher_task = asyncio.create_task(self._dispatch_loop(), name="devicebreeder-dispatcher")
        await self.state.set_watcher_running(True)
        await self._refresh_runtime_counts()
        await self.state.append_activity("watcher", "USB watcher started")

    async def stop(self) -> None:
        tasks: list[asyncio.Task[None] | None] = [self._watcher_task, self._dispatcher_task]
        self._watcher_task = None
        self._dispatcher_task = None
        for task in tasks:
            if task:
                task.cancel()
        for task in tasks:
            if task:
                with contextlib.suppress(asyncio.CancelledError):
                    await task

        await self.cancel_all_jobs(reason="Watcher stopped")
        await self.state.set_watcher_running(False)
        await self._refresh_runtime_counts()
        await self.state.append_activity("watcher", "USB watcher stopped")

    async def enqueue_device(self, device_id: str, *, force: bool = False) -> bool:
        package = await self.state.get_package()
        if package is None:
            return False
        device = await self.state.get_device(device_id)
        if device is None or not device.connected:
            return False
        if not force and device.last_successful_firmware == package.fingerprint:
            return False
        async with self._lock:
            if device_id in self._queued_ids or device_id in self._active_jobs:
                return False
            self._queued_ids.add(device_id)
            self._cancelled_ids.discard(device_id)
            await self._pending.put(device_id)
        await self._refresh_runtime_counts()
        await self.state.mutate_device(
            device_id,
            status="queued",
            progress=0,
            queued=True,
            active=False,
            message="Waiting for a flashing slot",
            last_error=None,
            selected_package=package.display_name(),
            selected_package_path=str(package.manifest_path),
        )
        await self.state.append_activity("flash_queue", f"Queued {device.port} for flashing", device_id=device_id, port=device.port)
        return True

    async def enqueue_all_connected(self, *, force: bool = False) -> int:
        count = 0
        for device in await self.state.list_devices():
            if device.connected and not device.active:
                if await self.enqueue_device(device.id, force=force):
                    count += 1
        return count

    async def enqueue_failed_devices(self) -> int:
        count = 0
        for device in await self.state.list_devices():
            if device.connected and device.status == "failed":
                if await self.enqueue_device(device.id, force=True):
                    count += 1
        return count

    async def refresh_scan(self) -> None:
        await self._reconcile_ports(list(list_ports.comports()))
        await self.state.append_activity("device_scan", "USB scan refreshed")

    async def has_pending_jobs(self) -> bool:
        devices = await self.state.list_devices()
        async with self._lock:
            return bool(self._queued_ids or self._active_jobs or any(device.active or device.queued for device in devices))

    async def cancel_device(self, device_id: str, *, reason: str = "Flash cancelled by user") -> bool:
        task: asyncio.Task[None] | None = None
        async with self._lock:
            if device_id in self._queued_ids:
                self._cancelled_ids.add(device_id)
                self._queued_ids.discard(device_id)
            task = self._active_jobs.get(device_id)
        if task is not None:
            task.cancel()
        device = await self.state.get_device(device_id)
        await self._refresh_runtime_counts()
        if device is not None:
            await self.state.mutate_device(
                device_id,
                queued=False,
                active=False,
                status="failed",
                message=reason,
                last_error=reason,
                last_flash_result="cancelled",
            )
            await self.state.append_log(device_id, f"[{utc_now().isoformat()}] {reason}")
            await self.state.append_activity("flash_cancel", reason, level="warning", device_id=device_id, port=device.port)
        return task is not None or device_id in self._cancelled_ids

    async def cancel_all_jobs(self, *, reason: str = "Flash jobs cancelled") -> None:
        async with self._lock:
            queued_ids = list(self._queued_ids)
            self._cancelled_ids.update(queued_ids)
            active_tasks = list(self._active_jobs.items())
            self._queued_ids.clear()
            self._pending = asyncio.Queue()
        for _, task in active_tasks:
            task.cancel()
        for device_id in queued_ids:
            device = await self.state.get_device(device_id)
            if device is not None:
                await self.state.mutate_device(
                    device_id,
                    queued=False,
                    active=False,
                    status="failed",
                    message=reason,
                    last_error=reason,
                    last_flash_result="cancelled",
                )
        await self._refresh_runtime_counts()

    async def _watch_loop(self) -> None:
        try:
            while True:
                settings = await self.state.get_settings()
                poll_interval = float(settings.get("poll_interval", 1.0))
                await self._reconcile_ports(list(list_ports.comports()))
                await asyncio.sleep(max(0.25, poll_interval))
        except asyncio.CancelledError:
            raise

    async def _reconcile_ports(self, ports: Iterable[ListPortInfo]) -> None:
        seen_ids: set[str] = set()
        package = await self.state.get_package()
        selected_package = package.display_name() if package else None
        selected_path = str(package.manifest_path) if package else None

        for info in ports:
            if info.device in IGNORED_PORTS:
                continue
            device_id = self._device_id_from_port(info)
            seen_ids.add(device_id)
            existing = await self.state.get_device(device_id)
            if existing is None:
                record = DeviceRecord(
                    id=device_id,
                    port=info.device,
                    description=info.description or "USB serial device",
                    hwid=info.hwid or "",
                    manufacturer=info.manufacturer,
                    product=info.product,
                    serial_number=info.serial_number,
                    location=getattr(info, "location", None),
                    vid=info.vid,
                    pid=info.pid,
                    status="detected",
                    message="Device connected",
                    connected=True,
                    selected_package=selected_package,
                    selected_package_path=selected_path,
                )
                await self.state.upsert_device(record)
                logger.info(
                    "device connected",
                    extra={"event": "device_connect", "device_id": device_id, "port": info.device, "description": record.description},
                )
                await self.state.append_activity("device_connect", f"Detected device on {info.device}", device_id=device_id, port=info.device)
                settings = await self.state.get_settings()
                if settings.get("auto_flash", True) and package:
                    await self.enqueue_device(device_id)
            else:
                existing.apply_port_metadata(
                    port=info.device,
                    description=info.description or "USB serial device",
                    hwid=info.hwid or "",
                    manufacturer=info.manufacturer,
                    product=info.product,
                    serial_number=info.serial_number,
                    location=getattr(info, "location", None),
                    vid=info.vid,
                    pid=info.pid,
                )
                existing.selected_package = selected_package
                existing.selected_package_path = selected_path
                if existing.status == "disconnected":
                    existing.status = "detected" if not existing.monitor_open else "monitoring"
                    existing.message = "Device reconnected"
                    logger.info(
                        "device reconnected",
                        extra={"event": "device_reconnect", "device_id": device_id, "port": info.device},
                    )
                    await self.state.append_activity("device_reconnect", f"Device reconnected on {info.device}", device_id=device_id, port=info.device)
                await self.state.upsert_device(existing)
                settings = await self.state.get_settings()
                if (
                    settings.get("auto_flash", True)
                    and package
                    and existing.last_successful_firmware != package.fingerprint
                    and existing.status != "failed"
                    and not existing.monitor_open
                ):
                    await self.enqueue_device(device_id)

        for device in await self.state.list_devices():
            if device.id not in seen_ids and device.connected:
                if device.monitor_open:
                    await self.monitor_manager.close_for_port(device.port, reason="Device disconnected", mark_for_reopen=False)
                status = device.status if device.status in {"completed", "failed"} else "disconnected"
                await self.state.mutate_device(device.id, connected=False, status=status, message="Device disconnected", queued=False, active=False)
                logger.warning(
                    "device disconnected",
                    extra={"event": "device_disconnect", "device_id": device.id, "port": device.port},
                )
                await self.state.append_activity("device_disconnect", f"Device disconnected from {device.port}", level="warning", device_id=device.id, port=device.port)

    async def _dispatch_loop(self) -> None:
        try:
            while True:
                device_id = await self._pending.get()
                async with self._lock:
                    self._queued_ids.discard(device_id)
                    cancelled = device_id in self._cancelled_ids
                    if cancelled:
                        self._cancelled_ids.discard(device_id)
                await self._refresh_runtime_counts()
                if cancelled:
                    await self._clear_stale_queued_device(device_id, reason="Queued flash job cancelled")
                    continue

                device = await self.state.get_device(device_id)
                if device is None:
                    continue
                if not device.connected:
                    await self._clear_stale_queued_device(device_id, reason="Device disconnected before flashing", status="disconnected")
                    continue
                if device.status != "queued" or not device.queued:
                    await self._clear_stale_queued_device(device_id, reason="Removed stale queue entry")
                    continue
                if await self.state.get_package() is None:
                    await self._clear_stale_queued_device(device_id, reason="No package selected", status="ready")
                    continue

                fresh_device = None
                while True:
                    fresh_device = await self.state.get_device(device_id)
                    if fresh_device is None:
                        break
                    if not fresh_device.connected:
                        await self._clear_stale_queued_device(device_id, reason="Device disconnected while waiting in queue", status="disconnected")
                        fresh_device = None
                        break
                    if fresh_device.status != "queued" or not fresh_device.queued:
                        await self._clear_stale_queued_device(device_id, reason="Removed stale queue entry")
                        fresh_device = None
                        break

                    settings = await self.state.get_settings()
                    max_parallel = int(settings.get("max_parallel", 4))
                    async with self._lock:
                        running_count = len(self._active_jobs)
                    if running_count < max_parallel:
                        break
                    await asyncio.sleep(0.1)
                if fresh_device is None:
                    continue

                async with self._lock:
                    cancelled = device_id in self._cancelled_ids
                    if cancelled:
                        self._cancelled_ids.discard(device_id)
                if cancelled:
                    await self._clear_stale_queued_device(device_id, reason="Queued flash job cancelled")
                    await self._refresh_runtime_counts()
                    continue

                task = asyncio.create_task(self._flash_device(device_id), name=f"flash-{device_id}")
                async with self._lock:
                    self._active_jobs[device_id] = task
                await self._refresh_runtime_counts()
                task.add_done_callback(lambda finished, current_id=device_id: asyncio.create_task(self._finalize_job(current_id, finished)))
        except asyncio.CancelledError:
            raise

    async def _finalize_job(self, device_id: str, task: asyncio.Task[None]) -> None:
        async with self._lock:
            self._active_jobs.pop(device_id, None)
            self._active_processes.pop(device_id, None)
        await self._refresh_runtime_counts()
        with contextlib.suppress(asyncio.CancelledError):
            await task

    def _device_id_from_port(self, info: ListPortInfo) -> str:
        serial = info.serial_number or ""
        if serial:
            source = f"serial:{serial}"
        else:
            source = f"{info.vid}:{info.pid}:{getattr(info, 'location', None) or info.hwid or info.device}"
        digest = hashlib.sha1(source.encode("utf-8")).hexdigest()[:12]
        return f"dev-{digest}"

    async def _flash_device(self, device_id: str) -> None:
        package = await self.state.get_package()
        device = await self.state.get_device(device_id)
        if device is None:
            return
        if package is None:
            await self._clear_stale_queued_device(device_id, reason="No package selected", status="ready")
            return
        if not device.connected:
            await self._clear_stale_queued_device(device_id, reason="Device disconnected before flashing", status="disconnected")
            return

        missing_files = [str(part.file) for part in package.parts if not part.file.exists()]
        if package.merged_file and not package.merged_file.file.exists():
            missing_files.append(str(package.merged_file.file))
        if missing_files:
            message = f"Package files missing: {', '.join(missing_files[:4])}"
            await self.state.mutate_device(device_id, status="failed", active=False, queued=False, message=message, last_error=message, last_flash_result="failed")
            await self.state.append_activity("package_validation", message, level="error", device_id=device_id, port=device.port)
            return

        settings = await self.state.get_settings()
        should_reopen_monitor = bool(settings.get("reopen_monitor_after_flash", False))
        closed_monitor = await self.monitor_manager.close_for_port(
            device.port,
            reason="Serial monitor closed automatically for flashing",
            mark_for_reopen=should_reopen_monitor,
        )

        try:
            await self.state.mutate_device(
                device_id,
                status="probing",
                queued=False,
                active=True,
                progress=0,
                attempts=device.attempts + 1,
                message="Connecting to bootloader",
                last_error=None,
                selected_package=package.display_name(),
                selected_package_path=str(package.manifest_path),
            )
            await self.state.append_log(device_id, f"[{utc_now().isoformat()}] Probing {device.port}")
            logger.info(
                "starting flash workflow",
                extra={"event": "flash_start", "device_id": device_id, "port": device.port, "package": package.display_name()},
            )
            await self.state.append_activity("flash_start", f"Starting flash on {device.port}", device_id=device_id, port=device.port, package=package.display_name())

            probe_ok = await self._run_command(
                device_id,
                build_probe_command(device.port),
                stage="probing",
                stage_message="Reading device identity",
            )
            if not probe_ok:
                await self.state.mutate_device(device_id, active=False, queued=False, last_flash_result="failed")
                return

            refreshed_device = await self.state.get_device(device_id)
            if refreshed_device and not chips_compatible(package.chip, refreshed_device.chip):
                message = f"Chip mismatch: package targets {package.chip}, device reported {refreshed_device.chip}"
                await self.state.mutate_device(
                    device_id,
                    status="failed",
                    active=False,
                    queued=False,
                    message=message,
                    last_error=message,
                    last_flash_result="failed",
                )
                await self.state.append_log(device_id, f"[{utc_now().isoformat()}] {message}")
                await self.state.append_activity("chip_mismatch", message, level="warning", device_id=device_id, port=device.port)
                return

            skip_override = settings.get("skip_flashed_override")
            baud_override = settings.get("baud_override")
            erase_override = settings.get("erase_all_override")
            await self.state.mutate_device(
                device_id,
                status="flashing",
                progress=1,
                message=f"Flashing {package.display_name()}",
            )
            await self.state.append_log(device_id, f"[{utc_now().isoformat()}] Flashing {package.display_name()}")
            flash_ok = await self._run_command(
                device_id,
                build_esptool_command(
                    package,
                    port=device.port,
                    baud_override=int(baud_override) if baud_override else None,
                    skip_flashed_override=skip_override,
                    erase_all_override=erase_override,
                ),
                stage="flashing",
                stage_message="Writing firmware",
            )

            if flash_ok:
                await self.state.mutate_device(
                    device_id,
                    status="completed",
                    progress=100,
                    active=False,
                    queued=False,
                    message=f"Firmware updated: {package.display_name()}",
                    last_successful_firmware=package.fingerprint,
                    last_flash_result="completed",
                    last_flash_at=utc_now(),
                )
                await self.state.append_log(device_id, f"[{utc_now().isoformat()}] Flash completed")
                logger.info(
                    "flash completed",
                    extra={"event": "flash_end", "device_id": device_id, "port": device.port, "result": "completed"},
                )
                await self.state.append_activity("flash_end", f"Completed flash on {device.port}", device_id=device_id, port=device.port, result="completed")
            else:
                await self.state.mutate_device(device_id, active=False, queued=False, last_flash_result="failed", last_flash_at=utc_now())
                logger.error(
                    "flash failed",
                    extra={"event": "flash_end", "device_id": device_id, "port": device.port, "result": "failed"},
                )
                await self.state.append_activity("flash_end", f"Flash failed on {device.port}", level="error", device_id=device_id, port=device.port, result="failed")
        except asyncio.CancelledError:
            message = "Flash cancelled"
            await self.state.mutate_device(
                device_id,
                status="failed",
                active=False,
                queued=False,
                message=message,
                last_error=message,
                last_flash_result="cancelled",
                last_flash_at=utc_now(),
            )
            await self.state.append_log(device_id, f"[{utc_now().isoformat()}] {message}")
            logger.warning(
                "flash cancelled",
                extra={"event": "flash_cancel", "device_id": device_id, "port": device.port},
            )
            await self.state.append_activity("flash_cancel", message, level="warning", device_id=device_id, port=device.port)
            raise
        finally:
            if closed_monitor and should_reopen_monitor:
                await asyncio.sleep(1.0)
                reopened_device = await self.state.get_device(closed_monitor["device_id"])
                if reopened_device and reopened_device.connected and not reopened_device.active:
                    await self.monitor_manager.open_for_device(reopened_device, baud_rate=int(closed_monitor["baud_rate"]))

    async def _run_command(self, device_id: str, command: list[str], *, stage: str, stage_message: str) -> bool:
        try:
            process = await asyncio.create_subprocess_exec(
                *command,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.STDOUT,
            )
        except FileNotFoundError as exc:
            message = f"Unable to launch esptool: {exc}"
            await self.state.append_log(device_id, message)
            await self.state.mutate_device(device_id, status="failed", message=message, last_error=message, progress=0)
            await self.state.append_activity("flash_error", message, level="error", device_id=device_id)
            return False

        async with self._lock:
            self._active_processes[device_id] = process

        last_lines: list[str] = []
        assert process.stdout is not None
        try:
            while True:
                raw_line = await process.stdout.readline()
                if not raw_line:
                    break
                line = raw_line.decode("utf-8", errors="replace").rstrip()
                last_lines.append(line)
                if len(last_lines) > 8:
                    last_lines.pop(0)
                await self.state.append_log(device_id, line)
                await self._apply_line_updates(device_id, line, stage=stage, stage_message=stage_message)
            return_code = await process.wait()
        except asyncio.CancelledError:
            process.kill()
            with contextlib.suppress(ProcessLookupError):
                await process.wait()
            raise
        finally:
            async with self._lock:
                self._active_processes.pop(device_id, None)

        current_device = await self.state.get_device(device_id)
        if return_code == 0:
            if stage == "probing":
                next_status = "monitoring" if current_device and current_device.monitor_open else "ready"
                await self.state.mutate_device(device_id, status=next_status, progress=0, message="Device ready for flashing")
            elif stage == "flashing":
                current_progress = current_device.progress if current_device else 0
                await self.state.mutate_device(
                    device_id,
                    status="verifying",
                    progress=max(95, current_progress),
                    message="Verifying flash result",
                )
            return True

        error_text = " | ".join(last_lines[-3:]) if last_lines else f"esptool failed with exit code {return_code}"
        await self.state.mutate_device(
            device_id,
            status="failed",
            message=error_text,
            last_error=error_text,
            progress=0 if stage == "probing" else (current_device.progress if current_device else 0),
        )
        return False

    async def _apply_line_updates(self, device_id: str, line: str, *, stage: str, stage_message: str) -> None:
        updates: dict[str, object] = {"message": line or stage_message}

        if match := PERCENT_RE.search(line):
            updates["progress"] = max(1, min(99, int(match.group(1))))
        elif "Hash of data verified" in line or "Hard resetting via RTS pin" in line or "Leaving..." in line:
            updates["progress"] = 99
        elif line.startswith("Writing at") or line.startswith("Wrote "):
            updates.setdefault("progress", 50)
        elif stage == "probing":
            updates.setdefault("progress", 0)

        if match := MAC_RE.search(line):
            updates["mac"] = match.group(1).lower()
        if match := CHIP_RE.search(line):
            chip = match.group(1).strip().rstrip(":")
            if chip and chip != "...":
                updates["chip"] = normalize_chip_name(chip)

        if line.startswith("Connecting"):
            updates["message"] = "Connecting to device"
        elif "Chip type:" in line or "Chip is" in line:
            updates["message"] = line
        elif "Changing baud rate" in line:
            updates["message"] = line
        elif "Compressed" in line:
            updates["message"] = "Uploading compressed image"
        elif "Hash of data verified" in line:
            updates["message"] = "Flash verified"

        await self.state.mutate_device(device_id, **updates)

    async def _refresh_runtime_counts(self) -> None:
        async with self._lock:
            active_jobs = len(self._active_jobs)
            queued_jobs = len(self._queued_ids)
        await self.state.set_runtime_counts(active_jobs=active_jobs, queued_jobs=queued_jobs)

    async def _clear_stale_queued_device(self, device_id: str, *, reason: str, status: str | None = None) -> None:
        device = await self.state.get_device(device_id)
        if device is None:
            return
        if not device.queued and device.status != "queued":
            return
        next_status = status or ("ready" if device.connected else "disconnected")
        await self.state.mutate_device(
            device_id,
            queued=False,
            active=False,
            status=next_status,
            message=reason,
        )
        await self.state.append_activity("flash_queue", reason, level="warning", device_id=device_id, port=device.port)
