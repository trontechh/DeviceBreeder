from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path

from devicebreeder.firmware import parse_esptool_write_flash_command, validate_firmware_package
from devicebreeder.platformio_package import PlatformioPackageRequest, create_package_from_platformio_project, discover_platformio_upload_recipe


class FirmwareParserTests(unittest.TestCase):
    def test_parse_esptool_write_flash_command(self) -> None:
        command = (
            "python -m esptool --chip esp32 --port COM4 --baud 921600 "
            "--before default-reset --after hard-reset "
            "write-flash -z --flash-mode dio --flash-size detect --flash-freq 40m "
            "0x1000 bootloader.bin 0x8000 partitions.bin 0x10000 firmware.bin"
        )
        manifest = parse_esptool_write_flash_command(command)
        self.assertEqual(manifest["chip"], "esp32")
        self.assertEqual(manifest["baud_rate"], 921600)
        self.assertEqual(len(manifest["parts"]), 3)
        self.assertEqual(manifest["parts"][2]["address"], "0x00010000")

    def test_validate_legacy_manifest_keys(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for filename in ("bootloader.bin", "partitions.bin", "firmware.bin"):
                (root / filename).write_bytes(b"bin")
            manifest = {
                "name": "legacy-package",
                "chip": "esp32",
                "flash_files": {
                    "0x1000": "bootloader.bin",
                    "0x8000": "partitions.bin",
                    "0x10000": "firmware.bin",
                },
            }
            manifest_path = root / "devicebreeder-package.json"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")

            validation = validate_firmware_package(manifest_path)
            self.assertTrue(validation.ok)
            self.assertEqual(len(validation.parts), 3)
            self.assertTrue(any("legacy" in warning.lower() for warning in validation.warnings))

    def test_platformio_build_artifact_fallback_for_esp32s3(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            project_dir = Path(tmp)
            build_dir = project_dir / ".pio" / "build" / "esp32s3"
            build_dir.mkdir(parents=True)
            for filename in ("bootloader.bin", "partitions.bin", "boot_app0.bin", "firmware.bin"):
                (build_dir / filename).write_bytes(b"bin")
            (project_dir / "platformio.ini").write_text("[env:esp32s3]\nboard_build.mcu = esp32s3\n", encoding="utf-8")

            recipe = discover_platformio_upload_recipe(project_dir=project_dir, build_dir=build_dir, environment="esp32s3")
            addresses = [part["address"] for part in recipe["parts"]]
            self.assertEqual(addresses, ["0x00000000", "0x00008000", "0x0000e000", "0x00010000"])

    def test_create_platformio_package_defaults_env_and_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            project_dir = root / "sample-project"
            build_dir = project_dir / ".pio" / "build" / "autoenv"
            build_dir.mkdir(parents=True)
            for filename in ("bootloader.bin", "partitions.bin", "boot_app0.bin", "firmware.bin"):
                (build_dir / filename).write_bytes(b"bin")
            (project_dir / "platformio.ini").write_text("[env:autoenv]\nboard_build.mcu = esp32s3\n", encoding="utf-8")

            previous_cwd = Path.cwd()
            try:
                os.chdir(root)
                result = create_package_from_platformio_project(
                    PlatformioPackageRequest(
                        project_dir=project_dir,
                        environment=None,
                        name="warehouse-s3",
                        version=None,
                        output_dir=None,
                    )
                )
            finally:
                os.chdir(previous_cwd)

            self.assertTrue(result.manifest_path.exists())
            self.assertEqual(result.manifest_path.parent, root.resolve() / "warehouse-s3")
            self.assertEqual(result.package["source_environment"], "autoenv")
            self.assertEqual(result.package["chip"], "esp32s3")

    def test_create_platformio_package_normalizes_duplicated_project_tail(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            project_dir = root / "platformio_project_commented"
            build_dir = project_dir / ".pio" / "build" / "sim"
            build_dir.mkdir(parents=True)
            for filename in ("bootloader.bin", "partitions.bin", "firmware.bin"):
                (build_dir / filename).write_bytes(b"bin")
            (project_dir / "platformio.ini").write_text("[env:sim]\nboard_build.mcu = esp32\n", encoding="utf-8")

            duplicated_project_dir = project_dir / project_dir.name
            result = create_package_from_platformio_project(
                PlatformioPackageRequest(
                    project_dir=duplicated_project_dir,
                    environment="sim",
                    name="dup-tail-project",
                    version=None,
                    output_dir=root / "out",
                )
            )

            self.assertTrue(result.manifest_path.exists())
            self.assertEqual(result.package["source_project_dir"], str(project_dir.resolve()))
            self.assertEqual(result.package["source_environment"], "sim")

    def test_platformio_idedata_includes_firmware_part(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            project_dir = root / "project"
            build_dir = project_dir / ".pio" / "build" / "sim"
            build_dir.mkdir(parents=True)
            for filename in ("bootloader.bin", "partitions.bin", "firmware.bin", "boot_app0.bin"):
                (build_dir / filename).write_bytes(b"bin")
            idedata = {
                "defines": ["ARDUINO_ESP32S3_DEV", "ARDUINO_ARCH_ESP32"],
                "extra": {
                    "flash_images": [
                        {"offset": "0x0000", "path": str(build_dir / "bootloader.bin")},
                        {"offset": "0x8000", "path": str(build_dir / "partitions.bin")},
                        {"offset": "0xe000", "path": str(build_dir / "boot_app0.bin")},
                    ],
                    "application_offset": "0x10000",
                },
            }
            (build_dir / "idedata.json").write_text(json.dumps(idedata), encoding="utf-8")
            (project_dir / "platformio.ini").write_text("[env:sim]\nboard_build.mcu = esp32s3\n", encoding="utf-8")

            recipe = discover_platformio_upload_recipe(project_dir=project_dir, build_dir=build_dir, environment="sim")
            addresses = [part["address"] for part in recipe["parts"]]
            self.assertEqual(addresses, ["0x00000000", "0x00008000", "0x0000e000", "0x00010000"])

    def test_esp32s3_legacy_bootloader_offset_is_corrected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            project_dir = Path(tmp)
            build_dir = project_dir / ".pio" / "build" / "sim"
            build_dir.mkdir(parents=True)
            for filename in ("bootloader.bin", "partitions.bin", "firmware.bin", "boot_app0.bin"):
                (build_dir / filename).write_bytes(b"bin")
            (project_dir / "platformio.ini").write_text("[env:sim]\nboard_build.mcu = esp32s3\n", encoding="utf-8")
            (build_dir / "flash_args").write_text(
                "0x1000 bootloader.bin 0x8000 partitions.bin 0x10000 firmware.bin",
                encoding="utf-8",
            )

            recipe = discover_platformio_upload_recipe(project_dir=project_dir, build_dir=build_dir, environment="sim")
            parts_by_name = {Path(part["file"]).name: part["address"] for part in recipe["parts"]}
            self.assertEqual(parts_by_name.get("bootloader.bin"), "0x00000000")
            self.assertEqual(parts_by_name.get("partitions.bin"), "0x00008000")
            self.assertEqual(parts_by_name.get("boot_app0.bin"), "0x0000e000")
            self.assertEqual(parts_by_name.get("firmware.bin"), "0x00010000")


if __name__ == "__main__":
    unittest.main()
