from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from devicebreeder.coordinator import DeviceBreederCoordinator
from devicebreeder.firmware import (
    FirmwarePackageError, archive_firmware_package, build_esptool_command,
    chips_compatible, load_firmware_package, normalize_chip_name, scan_firmware_packages,
)
from devicebreeder.models import DeviceRecord
from devicebreeder.platformio_package import PlatformioPackageRequest, create_package_from_platformio_project
from devicebreeder.serial_monitor import SerialMonitorManager
from devicebreeder.state import StateStore


def make_package(root: Path, name: str = "firmware", chip: str = "esp32") -> Path:
    folder = root / name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "firmware.bin").write_bytes(b"firmware-test-data")
    manifest = folder / "devicebreeder-package.json"
    manifest.write_text(json.dumps({
        "name": name, "chip": chip,
        "parts": [{"address": "0x10000", "file": "firmware.bin"}],
    }), encoding="utf-8")
    return manifest


class DeviceSupportTests(unittest.TestCase):
    def test_chip_variants_and_cross_family_mismatch(self):
        for reported in ("ESP32-D0WDQ6-V3 (revision v3.1)", "ESP32-PICO-D4", "ESP32-U4WDH", "ESP32-S0WD"):
            with self.subTest(reported=reported):
                self.assertTrue(chips_compatible("ESP32", reported))
                self.assertFalse(chips_compatible("esp32s3", reported))
        self.assertEqual(normalize_chip_name("ESP32-S3-PICO-1 (LGA56)"), "esp32s3")
        self.assertTrue(chips_compatible("ESP32-S3", "ESP32-S3 (QFN56) (revision v0.2)"))
        self.assertFalse(chips_compatible("esp32", "ESP32-S3"))

    def test_esptool_receives_canonical_chip_and_numeric_zero_offset(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest = make_package(Path(tmp), chip="ESP32-S3")
            raw = json.loads(manifest.read_text())
            raw["parts"][0]["address"] = 0
            manifest.write_text(json.dumps(raw))
            package = load_firmware_package(manifest)
            command = build_esptool_command(package, port="TEST-PORT")
            self.assertEqual(command[command.index("--chip") + 1], "esp32s3")
            self.assertIn("0x00000000", command)

    def test_multi_environment_builds_keep_chip_and_layout(self):
        with tempfile.TemporaryDirectory() as tmp, patch("devicebreeder.platformio_package.which", return_value=None):
            root = Path(tmp)
            project = root / "project"
            project.mkdir()
            # A generic ARCH_ESP32 define is shared by ESP32 and ESP32-S3 builds.
            (project / "platformio.ini").write_text(
                "[env:s3]\nboard = esp32-s3-devkitc-1\n[env:classic]\nboard = esp32dev\n"
            )
            for env, chip, boot_address in (("s3", "esp32s3", "0x00000000"), ("classic", "esp32", "0x00001000")):
                with self.subTest(env=env):
                    build = project / ".pio" / "build" / env
                    build.mkdir(parents=True)
                    for filename in ("bootloader.bin", "partitions.bin", "boot_app0.bin", "firmware.bin"):
                        (build / filename).write_bytes(b"test")
                    (build / "idedata.json").write_text(json.dumps({"defines": ["ARDUINO_ARCH_ESP32"]}))
                    result = create_package_from_platformio_project(PlatformioPackageRequest(
                        project_dir=project, environment=env, name=env, version="1", output_dir=root / env,
                    ))
                    self.assertEqual(result.package["chip"], chip)
                    parts = {part["file"]: part["address"] for part in result.package["parts"]}
                    self.assertEqual(parts["bootloader.bin"], boot_address)
                    self.assertEqual(parts["boot_app0.bin"], "0x0000e000")
                    self.assertEqual(load_firmware_package(result.manifest_path).chip, chip)

    def test_target_override_does_not_relabel_other_chip_build(self):
        with tempfile.TemporaryDirectory() as tmp, patch("devicebreeder.platformio_package.which", return_value=None):
            project = Path(tmp)
            build = project / ".pio" / "build" / "s3"
            build.mkdir(parents=True)
            (build / "firmware.bin").write_bytes(b"test")
            (project / "platformio.ini").write_text("[env:s3]\nboard_build.mcu = esp32s3\n")
            with self.assertRaisesRegex(FirmwarePackageError, "conflicts"):
                create_package_from_platformio_project(PlatformioPackageRequest(
                    project_dir=project, environment="s3", name="wrong-chip", version=None,
                    output_dir=project / "output", chip="esp32",
                ))
            self.assertFalse((project / "output").exists())

    def test_explicit_s3_target_applies_when_build_metadata_has_no_chip(self):
        with tempfile.TemporaryDirectory() as tmp, patch("devicebreeder.platformio_package.which", return_value=None):
            project = Path(tmp)
            build = project / ".pio" / "build" / "custom"
            build.mkdir(parents=True)
            for filename in ("firmware.bin", "bootloader.bin", "boot_app0.bin"):
                (build / filename).write_bytes(b"test")
            result = create_package_from_platformio_project(PlatformioPackageRequest(
                project_dir=project, environment="custom", name="s3", version=None,
                output_dir=project / "output", chip="ESP32-S3",
            ))
            self.assertEqual(result.package["chip"], "esp32s3")
            bootloader = next(part for part in result.package["parts"] if part["file"] == "bootloader.bin")
            self.assertEqual(bootloader["address"], "0x00000000")


class FirmwareDeletionTests(unittest.TestCase):
    def test_delete_is_recoverable_and_preserves_unrelated_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = make_package(root)
            notes = manifest.parent / "operator-notes.txt"
            notes.write_text("keep these notes")
            recovery = archive_firmware_package(manifest, scan_firmware_packages(root))
            self.assertFalse(manifest.exists())
            self.assertFalse((manifest.parent / "firmware.bin").exists())
            self.assertTrue((recovery / "firmware.bin").exists())
            self.assertTrue(load_firmware_package(recovery / manifest.name))
            self.assertEqual(notes.read_text(), "keep these notes")
            self.assertEqual(scan_firmware_packages(root), [])

    def test_shared_and_external_binaries_are_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first = make_package(root, "first")
            second = make_package(root, "second")
            raw = json.loads(second.read_text())
            raw["parts"][0]["file"] = "../first/firmware.bin"
            second.write_text(json.dumps(raw))
            recovery = archive_firmware_package(first, scan_firmware_packages(root))
            self.assertTrue((first.parent / "firmware.bin").exists())
            self.assertTrue(load_firmware_package(second))
            archive_firmware_package(second, scan_firmware_packages(root))
            self.assertTrue((first.parent / "firmware.bin").exists())
            self.assertTrue((recovery / first.name).exists())

    def test_invalid_manifest_can_be_deleted(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = make_package(root)
            manifest.write_text("{bad json")
            recovery = archive_firmware_package(manifest, scan_firmware_packages(root))
            self.assertTrue((recovery / manifest.name).exists())
            self.assertTrue((manifest.parent / "firmware.bin").exists())
            self.assertEqual(scan_firmware_packages(root), [])

    def test_failed_move_rolls_back_binary_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = make_package(root)
            catalog = scan_firmware_packages(root)
            rename = Path.rename
            def fail_manifest(source, target):
                if source == manifest.resolve():
                    raise PermissionError("test permission failure")
                return rename(source, target)
            with patch.object(Path, "rename", fail_manifest):
                with self.assertRaisesRegex(FirmwarePackageError, "permission failure"):
                    archive_firmware_package(manifest, catalog)
            self.assertTrue(load_firmware_package(manifest))


class StateAndWorkflowTests(unittest.IsolatedAsyncioTestCase):
    async def test_idle_usb_scan_emits_no_redundant_updates(self):
        from serial.tools.list_ports_common import ListPortInfo
        state = StateStore(settings={"auto_flash": False})
        manager = SerialMonitorManager(state)
        coordinator = DeviceBreederCoordinator(state, manager)
        queue = await state.subscribe()
        queue.get_nowait()
        port = ListPortInfo("/dev/ttyUSB-test")
        port.description = "ESP32 test"
        port.serial_number = "test-only"
        await coordinator._reconcile_ports([port])
        await state.set_runtime_counts(active_jobs=0, queued_jobs=0)
        initial = (await state.list_devices())[0]
        while not queue.empty():
            queue.get_nowait()
        await coordinator._reconcile_ports([port])
        await state.set_runtime_counts(active_jobs=0, queued_jobs=0)
        current = (await state.list_devices())[0]
        self.assertTrue(queue.empty())
        self.assertEqual(current.updated_at, initial.updated_at)
        self.assertGreaterEqual(current.last_seen, initial.last_seen)
        await coordinator._reconcile_ports([])
        self.assertEqual(queue.get_nowait()["data"]["connected"], False)

    async def test_classic_chip_probe_can_flash_and_s3_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = StateStore(settings={"auto_flash": False})
            coordinator = DeviceBreederCoordinator(state, SerialMonitorManager(state))
            await state.upsert_device(DeviceRecord(id="test", port="TEST", description="test", hwid="test"))
            manifest = make_package(Path(tmp))
            await state.set_package(load_firmware_package(manifest))
            stages = []
            async def run_fake(device_id, command, *, stage, stage_message):
                stages.append(stage)
                if stage == "probing":
                    await coordinator._apply_line_updates(device_id, "Chip type: ESP32-D0WDQ6-V3 (revision v3.1)", stage=stage, stage_message="test")
                return True
            with patch.object(coordinator, "_run_command", run_fake):
                await coordinator._flash_device("test")
                self.assertEqual((await state.get_device("test")).status, "completed")
                raw = json.loads(manifest.read_text())
                raw["chip"] = "esp32s3"
                manifest.write_text(json.dumps(raw))
                await state.set_package(load_firmware_package(manifest))
                stages.clear()
                await coordinator._flash_device("test")
                self.assertEqual(stages, ["probing"])
                self.assertIn("Chip mismatch", (await state.get_device("test")).last_error)

    async def test_delete_selected_package_clears_saved_selection_and_blocks_busy_jobs(self):
        from fastapi import HTTPException
        from devicebreeder.app import DeviceBreederApplication
        from devicebreeder.config import AppConfigStore
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = make_package(root)
            config = AppConfigStore(root / "settings.json")
            config.save_settings({"auto_flash": False, "package_scan_dir": str(root)})
            with patch("devicebreeder.app.AppConfigStore", return_value=config):
                app = DeviceBreederApplication()
            await app._rescan_packages()
            await app._select_package(str(manifest))
            await app.state.upsert_device(DeviceRecord(id="busy", port="TEST", description="test", hwid="test", queued=True))
            with self.assertRaises(HTTPException) as caught:
                await app._delete_package(str(manifest))
            self.assertEqual(caught.exception.status_code, 409)
            self.assertTrue(manifest.exists())
            await app.state.mutate_device("busy", queued=False)
            result = await app._delete_package(str(manifest))
            self.assertTrue(result["ok"])
            self.assertIsNone(await app.state.get_package())
            self.assertIsNone(config.load_settings()["last_package_path"])
            self.assertEqual(await app.state.get_package_catalog(), [])
            with self.assertRaises(HTTPException) as caught:
                await app._delete_package(str(root / "settings.json"))
            self.assertEqual(caught.exception.status_code, 404)
