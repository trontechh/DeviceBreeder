from __future__ import annotations

import asyncio
import contextlib
import logging
from dataclasses import dataclass

import serial
from serial import SerialException

from .models import DeviceRecord
from .state import StateStore

logger = logging.getLogger(__name__)


@dataclass(slots=True)
class MonitorSession:
    device_id: str
    port: str
    baud_rate: int
    serial_handle: serial.Serial
    task: asyncio.Task[None]
    stop_requested: bool = False


class SerialMonitorManager:
    def __init__(self, state: StateStore) -> None:
        self.state = state
        self._sessions_by_port: dict[str, MonitorSession] = {}
        self._device_to_port: dict[str, str] = {}
        self._lock = asyncio.Lock()

    async def open_for_device(self, device: DeviceRecord, *, baud_rate: int) -> dict[str, object]:
        async with self._lock:
            existing_port = self._device_to_port.get(device.id)
            if existing_port and existing_port in self._sessions_by_port:
                session = self._sessions_by_port[existing_port]
                if session.baud_rate == baud_rate:
                    return {"ok": True, "detail": f"Monitor already open on {device.port}", "device_id": device.id}
                await self._close_session_locked(session, reason="Reopening monitor with a new baud rate")

            if device.port in self._sessions_by_port:
                await self._close_session_locked(self._sessions_by_port[device.port], reason="Port reused by another device")

            try:
                serial_handle = await asyncio.to_thread(serial.Serial, device.port, baud_rate, timeout=0.25)
            except (SerialException, OSError) as exc:
                message = f"Unable to open serial monitor on {device.port}: {exc}"
                await self.state.append_activity("serial_monitor_open", message, level="error", device_id=device.id, port=device.port)
                return {"ok": False, "detail": message, "device_id": device.id}

            task = asyncio.create_task(self._reader_loop(device.id, device.port, serial_handle), name=f"monitor-{device.id}")
            session = MonitorSession(device_id=device.id, port=device.port, baud_rate=baud_rate, serial_handle=serial_handle, task=task)
            self._sessions_by_port[device.port] = session
            self._device_to_port[device.id] = device.port
            await self.state.set_runtime_counts(open_monitors=len(self._sessions_by_port))

        task.add_done_callback(lambda finished, port=device.port: asyncio.create_task(self._finalize_reader(port, finished)))
        await self.state.mutate_device(
            device.id,
            monitor_open=True,
            monitor_baud=baud_rate,
            status="monitoring" if not device.active else device.status,
            message=f"Serial monitor open at {baud_rate} baud",
        )
        await self.state.append_monitor_line(device.id, f"[monitor] Opened on {device.port} @ {baud_rate} baud")
        await self.state.append_activity(
            "serial_monitor_open",
            f"Opened serial monitor on {device.port}",
            device_id=device.id,
            port=device.port,
            baud_rate=baud_rate,
        )
        logger.info(
            "opened serial monitor",
            extra={"event": "serial_monitor_open", "device_id": device.id, "port": device.port, "baud_rate": baud_rate},
        )
        return {"ok": True, "detail": f"Opened serial monitor on {device.port}", "device_id": device.id}

    async def close_for_device(self, device_id: str, *, reason: str = "Closed by request") -> dict[str, object]:
        async with self._lock:
            port = self._device_to_port.get(device_id)
            if not port or port not in self._sessions_by_port:
                return {"ok": False, "detail": "Serial monitor is not open", "device_id": device_id}
            session = self._sessions_by_port[port]
            await self._close_session_locked(session, reason=reason)
        return {"ok": True, "detail": reason, "device_id": device_id}

    async def close_for_port(
        self,
        port: str,
        *,
        reason: str,
        mark_for_reopen: bool = False,
    ) -> dict[str, object] | None:
        async with self._lock:
            session = self._sessions_by_port.get(port)
            if session is None:
                return None
            await self._close_session_locked(session, reason=reason, mark_for_reopen=mark_for_reopen)
            return {"device_id": session.device_id, "baud_rate": session.baud_rate, "port": session.port}

    async def clear_buffer(self, device_id: str) -> None:
        await self.state.clear_monitor_logs(device_id)
        await self.state.append_monitor_line(device_id, "[monitor] Buffer cleared")

    async def shutdown(self) -> None:
        async with self._lock:
            sessions = list(self._sessions_by_port.values())
            self._sessions_by_port.clear()
            self._device_to_port.clear()
        for session in sessions:
            session.stop_requested = True
            session.task.cancel()
            with contextlib.suppress(Exception):
                await asyncio.to_thread(session.serial_handle.close)
        await self.state.set_runtime_counts(open_monitors=0)

    async def _close_session_locked(self, session: MonitorSession, *, reason: str, mark_for_reopen: bool = False) -> None:
        self._sessions_by_port.pop(session.port, None)
        self._device_to_port.pop(session.device_id, None)
        session.stop_requested = True
        with contextlib.suppress(Exception):
            await asyncio.to_thread(session.serial_handle.close)
        session.task.cancel()
        await self.state.set_runtime_counts(open_monitors=len(self._sessions_by_port))
        device = await self.state.get_device(session.device_id)
        if device is not None:
            status = device.status
            if status == "monitoring":
                status = "ready" if device.connected else "disconnected"
            await self.state.mutate_device(
                session.device_id,
                monitor_open=False,
                monitor_baud=None,
                monitor_requested_reopen=mark_for_reopen,
                status=status,
                message=reason,
            )
            await self.state.append_monitor_line(session.device_id, f"[monitor] {reason}")
            await self.state.append_activity(
                "serial_monitor_close",
                reason,
                device_id=session.device_id,
                port=session.port,
                baud_rate=session.baud_rate,
            )
            logger.info(
                "closed serial monitor",
                extra={"event": "serial_monitor_close", "device_id": session.device_id, "port": session.port, "reason": reason},
            )

    async def _finalize_reader(self, port: str, task: asyncio.Task[None]) -> None:
        with contextlib.suppress(asyncio.CancelledError, Exception):
            await task
        async with self._lock:
            session = self._sessions_by_port.get(port)
            if session is not None and session.task is task:
                self._sessions_by_port.pop(port, None)
                self._device_to_port.pop(session.device_id, None)
        await self.state.set_runtime_counts(open_monitors=len(self._sessions_by_port))

    async def _reader_loop(self, device_id: str, port: str, serial_handle: serial.Serial) -> None:
        try:
            while True:
                raw = await asyncio.to_thread(serial_handle.readline)
                if not raw:
                    await asyncio.sleep(0.02)
                    continue
                line = raw.decode("utf-8", errors="replace").rstrip("\r\n")
                await self.state.append_monitor_line(device_id, line)
                logger.info(
                    "serial monitor data",
                    extra={"event": "serial_monitor_data", "device_id": device_id, "port": port, "line": line[:240]},
                )
        except asyncio.CancelledError:
            raise
        except (SerialException, OSError) as exc:
            message = f"Serial monitor disconnected on {port}: {exc}"
            await self.state.append_monitor_line(device_id, f"[monitor] {message}")
            await self.state.append_activity("serial_monitor_error", message, level="warning", device_id=device_id, port=port)
            device = await self.state.get_device(device_id)
            if device is not None:
                status = "disconnected" if not device.connected else "ready"
                await self.state.mutate_device(device_id, monitor_open=False, monitor_baud=None, status=status, message=message)
            logger.warning(
                "serial monitor error",
                extra={"event": "serial_monitor_error", "device_id": device_id, "port": port, "detail": str(exc)},
            )
        finally:
            with contextlib.suppress(Exception):
                await asyncio.to_thread(serial_handle.close)
