from __future__ import annotations

import hashlib
import io
import json
import struct
import tempfile
import unittest
import zipfile
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from fastapi.testclient import TestClient

from devicebreeder.app import DeviceBreederApplication
from devicebreeder.config import AppConfigStore
from devicebreeder.firmware import FirmwarePackageError, load_firmware_package
from devicebreeder.package_import import MANIFEST
from devicebreeder.platformio_package import PlatformioPackageRequest, create_package_from_platformio_project


def archive(version="1", prefix="", content=b"app", **fields):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as out:
        out.writestr(prefix + MANIFEST, json.dumps({
            "name": "Build", "version": version, "chip": "esp32s3", "flashSize": "8MB",
            "images": [{"file": "images/app.bin", "offset": "0x10000"}], **fields,
        }))
        out.writestr(prefix + "images/app.bin", content)
        out.writestr(prefix + "ignore.txt", "not firmware")
    return buffer.getvalue()


def application(chip_id):
    # One minimal ESP-IDF application segment with a checksum and appended digest.
    header = bytearray(24)
    header[:2] = b"\xe9\x01"
    header[12] = chip_id
    header[23] = 1
    data = b"\x32\x54\xcd\xab" + bytes(252)
    checksum = 0xef
    for byte in data:
        checksum ^= byte
    image = header + struct.pack("<II", 0x3f400020, len(data)) + data + bytes(15) + bytes([checksum])
    return bytes(image + hashlib.sha256(image).digest())


class PackageImportTests(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
        self.config = AppConfigStore(self.root / "settings.json")
        self.config.path.write_text(json.dumps({"package_scan_dir": str(self.root), "auto_flash": True}))
        stack.enter_context(patch("devicebreeder.app.AppConfigStore", return_value=self.config))
        stack.enter_context(patch("devicebreeder.coordinator.list_ports.comports", return_value=[]))
        self.command = stack.enter_context(patch("asyncio.create_subprocess_exec", side_effect=AssertionError("USB access")))
        self.app = DeviceBreederApplication()
        self.client = stack.enter_context(TestClient(self.app.fastapi))

    def upload(self, name, data, status=200):
        response = self.client.post("/api/packages/import", files={"files": (name, data)})
        self.assertEqual(response.status_code, status, response.text)
        return response.json()

    def snapshot(self):
        return self.client.get("/api/state").json()

    def test_versions_are_independent_selected_and_persistent(self):
        self.assertFalse(self.snapshot()["settings"]["auto_flash"])
        first = self.upload("build.ZIP", archive(prefix="release/"))
        self.assertTrue(first["created"])
        self.assertFalse((Path(first["package"]["base_dir"]) / "ignore.txt").exists())
        self.assertFalse(self.upload("renamed.zip", archive())["created"])
        self.client.post("/api/settings", json={"auto_flash": True, "erase_all_override": True})
        second = self.upload("build.zip", archive("2", content=b"updated"))["package"]
        state = self.snapshot()
        self.assertFalse(state["settings"]["auto_flash"])
        self.assertIsNone(state["settings"]["erase_all_override"])
        self.assertEqual(len(state["package_catalog"]), 2)
        self.assertEqual(state["package"]["fingerprint"], second["fingerprint"])
        self.assertEqual(self.config.load_settings()["last_package_path"], second["manifest_path"])
        self.assertEqual((Path(first["package"]["base_dir"]) / "images/app.bin").read_bytes(), b"app")
        changed = self.upload("build.zip", archive("2", content=b"another revision"))
        self.assertNotEqual(changed["package"]["manifest_path"], second["manifest_path"])
        self.command.assert_not_called()

    def test_reimport_after_delete_keeps_recovery_archive(self):
        package = self.upload("one.zip", archive())["package"]
        response = self.client.post("/api/packages/delete", json={"path": package["manifest_path"]})
        self.assertEqual(response.status_code, 200)
        recovery = Path(response.json()["recovery_path"]) / MANIFEST
        self.assertTrue(self.upload("one.zip", archive())["created"])
        self.assertTrue(recovery.is_file())
        self.assertEqual(len(self.snapshot()["package_catalog"]), 1)

    def test_invalid_import_leaves_selection_and_library_unchanged(self):
        original = self.upload("good.zip", archive())["package"]
        for data in (
            b"not a zip", archive(content=application(0)), archive(prefix="../"), archive(content=b""), archive(erase_all="false"),
            archive(images=[[0, "../settings.json"]]), archive(images=[[0, str(self.config.path)]]),
            archive(images=[[0, "missing.bin"]]), archive(images=[[0, "images/app.bin"], [4, "images/app.bin"]]),
        ):
            self.upload("bad.zip", data, 400)
        state = self.snapshot()
        self.assertEqual(state["package"]["manifest_path"], original["manifest_path"])
        self.assertEqual(len(list(self.root.rglob(MANIFEST))), 1)
        self.assertEqual(list(self.root.glob(".devicebreeder-import-*")), [])
        self.assertEqual(self.client.post("/api/packages/scan", json={"scan_dir": str(self.root / "missing")}).status_code, 400)
        self.assertEqual(self.config.load_settings()["package_scan_dir"], str(self.root))

    def test_browser_folder_upload_preserves_relative_references(self):
        response = self.client.post("/api/packages/import", files=[
            ("files", ("folder/" + MANIFEST, json.dumps({"parts": [[0, "assets/boot.bin"]]}))),
            ("files", ("folder/assets/boot.bin", b"image")),
        ])
        self.assertEqual(response.status_code, 200, response.text)
        self.assertEqual(self.snapshot()["package"]["parts"][0]["file"], "assets/boot.bin")

    def test_application_bin_requires_valid_image_and_known_chip(self):
        for code, chip in ((0, "esp32"), (9, "esp32s3")):
            data = application(code)
            result = self.upload("update.bin", data)["package"]
            self.assertTrue(result["application_only"])
            self.assertEqual(result["chip"], chip)
            self.assertFalse(result["erase_all"])
            self.assertEqual(result["parts"], [{"address": "0x00010000", "file": "firmware.bin"}])
            self.assertEqual(self.snapshot()["package"]["manifest_path"], result["manifest_path"])
        for bad in (data[:-1], data[:32] + bytes(4) + data[36:], application(8), b"unknown", data + b"extra"):
            self.upload("bad.bin", bad, 400)
        self.command.assert_not_called()

    def test_busy_library_rejects_reselection_and_import(self):
        current = self.upload("good.zip", archive())["package"]
        with patch.object(self.app.coordinator, "has_pending_jobs", return_value=True):
            self.upload("busy.zip", archive("2"), 409)
            response = self.client.post("/api/package/select", json={"path": current["manifest_path"]})
            self.assertEqual(response.status_code, 409)
            self.assertEqual(self.client.post("/api/packages/delete", json={"path": current["manifest_path"]}).status_code, 409)
        self.assertEqual(len(list(self.root.rglob(MANIFEST))), 1)
        self.assertEqual(self.client.post("/api/settings", json={"erase_all_override": "false"}).status_code, 422)


class PlatformIOImportTests(unittest.TestCase):
    def test_moved_build_missing_dependency_and_new_build_do_not_replace_live_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            build = root / ".pio/build/s3"
            build.mkdir(parents=True)
            (root / "platformio.ini").write_text("[env:s3]\nboard_build.mcu = esp32s3\n")
            (build / "idedata.json").write_text(json.dumps({
                "extra": {"flash_images": [
                    {"offset": 0, "path": "C:\\other\\.pio\\build\\s3\\bootloader.bin"},
                    {"offset": 32768, "path": "/old/.pio/build/s3/partitions.bin"},
                    {"offset": 57344, "path": "/old/framework/boot_app0.bin"},
                ], "application_offset": "0x10000"},
            }))
            for name in ("firmware.bin", "bootloader.bin", "partitions.bin", "boot_app0.bin"):
                (build / name).write_bytes(b"original")
            request = PlatformioPackageRequest(root, "s3", "factory", "1", root / "out")
            initial = create_package_from_platformio_project(request)
            self.assertEqual(len(initial.package["parts"]), 4)
            self.assertEqual(create_package_from_platformio_project(request).manifest_path, initial.manifest_path)
            (build / "firmware.bin").write_bytes(b"new")
            request.version = "2"
            second = create_package_from_platformio_project(request)
            self.assertNotEqual(second.manifest_path, initial.manifest_path)
            self.assertEqual((second.manifest_path.parent / "firmware.bin").read_bytes(), b"new")
            (build / "boot_app0.bin").unlink()
            with patch("devicebreeder.platformio_package._find_boot_app0", return_value=None):
                with self.assertRaisesRegex(FirmwarePackageError, "boot_app0.bin"):
                    create_package_from_platformio_project(request)
            self.assertEqual(load_firmware_package(initial.manifest_path).fingerprint, initial.package["fingerprint"])
