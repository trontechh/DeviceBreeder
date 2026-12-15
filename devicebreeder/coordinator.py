from __future__ import annotations

import asyncio
import contextlib
import hashlib
import logging
import re
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

from serial.tools import list_ports
from serial.tools.list_ports_common import ListPortInfo

from .firmware import (
    FirmwarePackageError, build_esptool_command, build_probe_command,
    chips_compatible, normalize_chip_name, stage_firmware,
)
from .models import DeviceRecord, FirmwarePackage, utc_now
from .serial_monitor import SerialMonitorManager
from .state import StateStore

logger = logging.getLogger(__name__)

PERCENT_RE = re.compile(r"\((\d+)\s?%\)")
MAC_RE = re.compile(r"([0-9A-Fa-f]{2}(?::[0-9A-Fa-f]{2}){5})")
CHIP_RE = re.compile(r"(?:Chip type:|Chip is|Detecting chip type\.\.\.)\s*(.+)$")
IGNORED_PORTS = {"/dev/ttyS0"}


@dataclass(frozen=True)
class FlashJob:
    device_id: str
    port: str
    package: FirmwarePackage
    settings: dict
    force: bool


class DeviceBreederCoordinator:
    def __init__(self, state: StateStore, monitor_manager: SerialMonitorManager) -> None:
        self.state = state
        self.monitor_manager = monitor_manager
        self._watcher_task: asyncio.Task[None] | None = None
        self._dispatcher_task: asyncio.Task[None] | None = None
        # Dicts preserve FIFO order and let cancellation remove a specific job.
        self._pending: dict[str, FlashJob] = {}
        self._wake_dispatcher = asyncio.Event()
        self._attached_success: dict[str, str] = {}
        self._mac_success: dict[str, str] = {}
        self._scan_lock = asyncio.Lock()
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
        if not force and (
            device.monitor_open or device.status not in {"ready", "detected"}
            or device.last_successful_firmware == package.fingerprint
            or self._attached_success.get(device_id) == package.fingerprint
        ):
            return False
        job = FlashJob(device_id, device.port, package, await self.state.get_settings(), force)
        async with self._lock:
            if device_id in self._pending or device_id in self._active_jobs:
                return False
            self._pending[device_id] = job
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
        self._wake_dispatcher.set()
        await self._refresh_runtime_counts()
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
            return bool(self._pending or self._active_jobs or any(device.active or device.queued for device in devices))

    async def cancel_device(self, device_id: str, *, reason: str = "Flash cancelled by user") -> bool:
        async with self._lock:
            queued = self._pending.pop(device_id, None)
            task = self._active_jobs.get(device_id)
        if task is None and queued is None:
            return False
        if task is not None:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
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
        return True

    async def cancel_all_jobs(self, *, reason: str = "Flash jobs cancelled") -> None:
        async with self._lock:
            queued = list(self._pending)
            self._pending.clear()
            active = list(self._active_jobs.items())
            for _, task in active:
                task.cancel()
        await asyncio.gather(*(task for _, task in active), return_exceptions=True)
        for device_id in queued + [key for key, _ in active]:
            await self.state.mutate_device(
                device_id, queued=False, active=False, status="failed",
                message=reason, last_error=reason, last_flash_result="cancelled",
            )
        await self._refresh_runtime_counts()

    async def clear_devices(self) -> list[str]:
        async with self._scan_lock:
            await self.cancel_all_jobs(reason="Cleared from UI")
            await self.monitor_manager.shutdown()
            return await self.state.clear_all_devices()

    async def _watch_loop(self) -> None:
        try:
            while True:
                settings = await self.state.get_settings()
                poll_interval = float(settings.get("poll_interval") or 1.0)
                await self._reconcile_ports(list(list_ports.comports()))
                await asyncio.sleep(max(0.25, poll_interval))
        except asyncio.CancelledError:
            raise

    async def _reconcile_ports(self, ports: Iterable[ListPortInfo]) -> None:
        async with self._scan_lock:
            await self._update_ports(ports)

    async def _update_ports(self, ports: Iterable[ListPortInfo]) -> None:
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
                    status="completed" if package and self._attached_success.get(device_id) == package.fingerprint else "detected",
                    last_successful_firmware=self._attached_success.get(device_id),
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
                if settings.get("auto_flash", False) and package:
                    await self.enqueue_device(device_id)
            else:
                reconnected = not existing.connected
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
                if not existing.active and not existing.queued:
                    existing.selected_package = selected_package
                    existing.selected_package_path = selected_path
                if reconnected:
                    # The same USB bridge can now be attached to a different board.
                    existing.last_successful_firmware = None
                    existing.mac = existing.chip = None
                    existing.progress = 0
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
                    settings.get("auto_flash", False)
                    and package
                    and existing.last_successful_firmware != package.fingerprint
                    and existing.status != "failed"
                    and not existing.monitor_open
                ):
                    await self.enqueue_device(device_id)

        for key in self._attached_success.keys() - seen_ids:
            self._attached_success.pop(key, None)
        for device in await self.state.list_devices():
            if device.id not in seen_ids and device.connected:
                if device.active or device.queued:
                    await self.cancel_device(device.id, reason="Device disconnected")
                if device.monitor_open:
                    await self.monitor_manager.close_for_port(device.port, reason="Device disconnected", mark_for_reopen=False)
                status = device.status if device.status in {"completed", "failed"} else "disconnected"
                await self.state.mutate_device(device.id, connected=False, status=status, message="Device disconnected", queued=False, active=False)
                logger.warning(
                    "device disconnected",
                    extra={"event": "device_disconnect", "device_id": device.id, "port": device.port},
                )
                await self.state.append_activity("device_disconnect", f"Device disconnected from {device.port}", level="warning", device_id=device.id, port=device.port)

    def notify_capacity_change(self) -> None:
        self._wake_dispatcher.set()

    async def _dispatch_loop(self) -> None:
        while True:
            await self._wake_dispatcher.wait()
            self._wake_dispatcher.clear()
            while True:
                limit = int((await self.state.get_settings()).get("max_parallel") or 4)
                async with self._lock:
                    if not self._pending or len(self._active_jobs) >= limit:
                        break
                    device_id = next(iter(self._pending))
                    job = self._pending.pop(device_id)
                    task = asyncio.create_task(self._flash_device(device_id, job), name=f"flash-{device_id}")
                    self._active_jobs[device_id] = task
                    task.add_done_callback(
                        lambda done, key=device_id: asyncio.create_task(self._finalize_job(key, done))
                    )
                await self._refresh_runtime_counts()

    async def _finalize_job(self, device_id: str, task: asyncio.Task[None]) -> None:
        async with self._lock:
            if self._active_jobs.get(device_id) is not task:
                return
            self._active_jobs.pop(device_id, None)
            self._active_processes.pop(device_id, None)
        await self._refresh_runtime_counts()
        self._wake_dispatcher.set()
        with contextlib.suppress(asyncio.CancelledError):
            await task

    def _device_id_from_port(self, info: ListPortInfo) -> str:
        # Even factory-identical bridges can report the same serial number.
        source = f"{info.device}:{info.vid}:{info.pid}:{info.serial_number}:{info.location}"
        digest = hashlib.sha1(source.encode("utf-8")).hexdigest()[:12]
        return f"dev-{digest}"

    async def _flash_device(self, device_id: str, job: FlashJob | None = None) -> None:
        device = await self.state.get_device(device_id)
        if device is None:
            return
        if job is None:
            package = await self.state.get_package()
            if package is None:
                await self._clear_stale_queued_device(device_id, reason="No package selected", status="ready")
                return
            job = FlashJob(device_id, device.port, package, await self.state.get_settings(), False)
        if not device.connected or device.port != job.port:
            await self._clear_stale_queued_device(device_id, reason="Device changed before flashing", status="disconnected")
            return
        try:
            with tempfile.TemporaryDirectory(prefix="devicebreeder-job-") as directory:
                copy = asyncio.create_task(asyncio.to_thread(stage_firmware, job.package, Path(directory)))
                try:
                    staged = await asyncio.shield(copy)
                except asyncio.CancelledError:
                    # Wait for the worker to release the files before removing the directory.
                    await asyncio.gather(copy, return_exceptions=True)
                    raise
                await self._execute_job(device, job, staged)
        except (OSError, FirmwarePackageError, ValueError) as exc:
            message = f"Flash aborted: {exc}"
            await self.state.mutate_device(
                device_id, status="failed", active=False, queued=False, message=message,
                last_error=message, last_flash_result="failed",
            )
            await self.state.append_activity("flash_error", message, level="error", device_id=device_id, port=device.port)

    async def _execute_job(self, device: DeviceRecord, job: FlashJob, staged: FirmwarePackage) -> None:
        device_id, package, settings = job.device_id, job.package, job.settings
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
                mac=None,
                chip=None,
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
            if not refreshed_device or not refreshed_device.connected or refreshed_device.port != job.port:
                raise FirmwarePackageError("Device changed during probing.")
            if not chips_compatible(package.chip, refreshed_device.chip):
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

            mac = refreshed_device.mac
            if mac and not job.force and self._mac_success.get(mac) == package.fingerprint:
                self._attached_success[device_id] = package.fingerprint
                await self.state.mutate_device(
                    device_id, status="completed", active=False, queued=False, progress=100,
                    last_successful_firmware=package.fingerprint, last_flash_result="skipped",
                    message="Skipped. This board already received this firmware in this session.",
                )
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
                    staged,
                    port=device.port,
                    baud_override=int(baud_override) if baud_override else None,
                    skip_flashed_override=skip_override,
                    erase_all_override=erase_override,
                ),
                stage="flashing",
                stage_message="Writing firmware",
            )

            if flash_ok:
                self._attached_success[device_id] = package.fingerprint
                if mac:
                    self._mac_success[mac] = package.fingerprint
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
            queued_jobs = len(self._pending)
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
