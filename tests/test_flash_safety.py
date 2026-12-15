from __future__ import annotations

import asyncio
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from serial.tools.list_ports_common import ListPortInfo

from devicebreeder.coordinator import DeviceBreederCoordinator
from devicebreeder.firmware import (
    build_esptool_command, load_firmware_package, scan_firmware_packages, validate_firmware_package,
)
from devicebreeder.serial_monitor import SerialMonitorManager
from devicebreeder.state import StateStore


def manifest(root, name="example", **options):
    folder = root / name
    folder.mkdir(exist_ok=True)
    (folder / "image.bin").write_bytes(name.encode())
    path = folder / "devicebreeder-package.json"
    path.write_text(json.dumps({
        "name": name, "chip": "esp32", "parts": [[65536, "image.bin"]], **options,
    }))
    return path


class ValidationTests(unittest.TestCase):
    def test_only_explicit_boolean_enables_full_erase(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for options in ({"erase_all": "false"}, {"erase": 1}, {"erase_all": None},
                            {"erase": True, "erase_all": False}, {"skip": "0"},
                            {"extra_args": ["-e"]}, {"extra_esptool_args": ["--erase-all"]},
                            {"extra_esptool_args": ["--flash-size", "-e"]}):
                with self.subTest(options=options):
                    self.assertFalse(validate_firmware_package(manifest(root, **options)).ok)
            for flag in (False, True):
                package = load_firmware_package(manifest(root, erase_all=flag))
                self.assertEqual("--erase-all" in build_esptool_command(package, port="TEST"), flag)

    def test_bad_entry_cannot_break_library_scan(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest(root, "good")
            for index, parts in enumerate((
                [[-1, "image.bin"]], [[0, "image.bin"], [4, "image.bin"]],
                [[65536, "image.bin"], [65536, "image.bin"]], [[0, "."]],
                [[8192, "image.bin"]], [[True, "image.bin"]],
            )):
                manifest(root, str(index), parts=parts, flashSize="8KB")
            catalog = scan_firmware_packages(root)
            self.assertEqual(len(catalog), 7)
            self.assertEqual([item.name for item in catalog if item.ok], ["good"])


def port(name):
    info = ListPortInfo(name)
    info.serial_number = "shared-serial"
    return info


class CoordinatorTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.state = StateStore(settings={"auto_flash": False, "max_parallel": 1})
        self.c = DeviceBreederCoordinator(self.state, SerialMonitorManager(self.state))
        self.a = load_firmware_package(manifest(self.root, "A"))
        self.b = load_firmware_package(manifest(self.root, "B"))
        await self.state.set_package(self.a)
        self.ports = [port("TEST1"), port("TEST2")]
        await self.c._reconcile_ports(self.ports)
        self.ids = [d.id for d in await self.state.list_devices()]
        self.assertEqual(len(set(self.ids)), 2)
        self.calls = []
        self.started = asyncio.Event()
        self.release = asyncio.Event()
        self.mac = "01:02:03:04:05:06"

        async def fake(device_id, command, *, stage, stage_message):
            if stage == "probing":
                await self.state.mutate_device(device_id, chip="esp32", mac=self.mac)
            else:
                self.started.set()
                await self.release.wait()
                self.calls.append((device_id, Path(command[-1]).read_bytes(), "--erase-all" in command))
            return True

        command_patch = patch.object(self.c, "_run_command", side_effect=fake)
        command_patch.start()
        self.addCleanup(command_patch.stop)
        self.c._dispatcher_task = asyncio.create_task(self.c._dispatch_loop())
        self.addAsyncCleanup(self.c.stop)

    async def idle(self):
        async def wait():
            while await self.c.has_pending_jobs():
                await asyncio.sleep(0.005)
        await asyncio.wait_for(wait(), 3)

    async def test_pending_jobs_keep_selected_bytes_settings_and_label(self):
        for key in self.ids:
            self.assertTrue(await self.c.enqueue_device(key, force=True))
        await asyncio.wait_for(self.started.wait(), 3)
        self.assertEqual((await self.state.get_snapshot())["health"]["queued_jobs"], 1)
        await self.state.set_package(self.b)
        await self.state.update_settings(erase_all_override=True)
        await self.c._reconcile_ports(self.ports)
        self.assertEqual([d.selected_package for d in await self.state.list_devices()], ["A", "A"])
        self.release.set()
        await self.idle()
        self.assertEqual(self.calls, [(key, b"A", False) for key in self.ids])

    async def test_snapshot_and_changed_source(self):
        for key in self.ids:
            await self.c.enqueue_device(key, force=True)
        await asyncio.wait_for(self.started.wait(), 3)
        self.a.parts[0].file.write_bytes(b"changed")
        self.release.set()
        await self.idle()
        self.assertEqual(self.calls, [(self.ids[0], b"A", False)])
        self.assertIn("changed", (await self.state.get_device(self.ids[1])).last_error)

    async def test_clear_all_wakes_dispatcher_before_and_during_a_batch(self):
        await asyncio.sleep(0)
        await self.c.clear_devices()
        await self.c._reconcile_ports(self.ports)
        await self.c.enqueue_all_connected()
        await asyncio.wait_for(self.started.wait(), 3)
        await self.c.clear_devices()
        self.release.set()
        await self.c._reconcile_ports(self.ports)
        self.assertTrue(await self.c.enqueue_device(self.ids[1], force=True))
        await self.idle()
        self.assertEqual(self.calls, [(self.ids[1], b"A", False)])

    async def test_cleanup_does_not_flash_same_board_again(self):
        self.release.set()
        await self.c._reconcile_ports(self.ports[:1])
        await self.state.update_settings(auto_flash=True)
        await self.c._reconcile_ports(self.ports[:1])
        await self.idle()
        self.assertEqual(await self.c.enqueue_all_connected(), 0)
        await self.state.remove_devices(lambda d: d.status == "completed")
        await self.c._reconcile_ports(self.ports[:1])
        await self.idle()
        self.assertEqual(len(self.calls), 1)
        await self.c._reconcile_ports([])
        await self.c._reconcile_ports(self.ports[1:])
        await self.idle()
        self.assertEqual(len(self.calls), 1)
        await self.c._reconcile_ports([])
        self.mac = "01:02:03:04:05:07"
        await self.c._reconcile_ports(self.ports[1:])
        await self.idle()
        self.assertEqual(len(self.calls), 2)
        self.assertTrue(await self.c.enqueue_device(self.ids[1], force=True))
        await self.idle()
        self.assertEqual(len(self.calls), 3)

    async def test_a_different_package_is_ready_after_success(self):
        self.release.set()
        await self.c.enqueue_device(self.ids[0])
        await self.idle()
        await self.state.set_package(self.b)
        self.assertEqual((await self.state.get_device(self.ids[0])).status, "ready")
        self.assertTrue(await self.c.enqueue_device(self.ids[0]))
        await self.idle()
        self.assertEqual([data for _, data, _ in self.calls], [b"A", b"B"])

    async def test_stop_while_waiting_for_a_slot_does_not_leave_a_stale_job(self):
        await self.c.enqueue_all_connected()
        await asyncio.wait_for(self.started.wait(), 3)
        self.assertTrue(await self.c.cancel_device(self.ids[1]))
        self.release.set()
        await self.idle()
        self.assertEqual(len(self.calls), 1)
        self.assertFalse(await self.c.cancel_device(self.ids[0]))
        self.assertEqual((await self.state.get_device(self.ids[0])).status, "completed")

    async def test_listener_receives_snapshot_and_later_updates_after_overflow(self):
        queue = await self.state.subscribe()
        for n in range(queue.maxsize):
            await self.state.append_monitor_line(self.ids[0], str(n))
        event = queue.get_nowait()
        self.assertEqual(event["type"], "snapshot")
        self.assertEqual(event["data"]["monitor_logs"][self.ids[0]][-1], str(queue.maxsize - 1))
        await self.state.append_monitor_line(self.ids[0], "still live")
        self.assertEqual(queue.get_nowait()["data"]["lines"][-1], "still live")
