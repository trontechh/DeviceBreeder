"""Import a portable firmware package without exposing a partial library entry."""

from __future__ import annotations

import itertools
import json
import re
import stat
import struct
import tempfile
import zipfile
import zlib
from pathlib import Path
from typing import BinaryIO

from esptool.bin_image import LoadFirmwareImage
from esptool.util import FatalError

from .firmware import MAX_FLASH, FirmwarePackageError, _load_manifest_dict, load_firmware_package
from .models import FirmwarePackage

MANIFEST = "devicebreeder-package.json"
MAX_BYTES = 256 * 1024 * 1024
MAX_ENTRIES = 4096


def _target(root: Path, name: str) -> Path:
    parts = name.split("/")
    if len(parts) > 64 or any(
        part in {"", ".", "..", ".devicebreeder-trash"} or "\\" in part or ":" in part
        or "\0" in part or part.endswith((" ", ".")) for part in parts
    ):
        raise FirmwarePackageError(f"Invalid package path {name!r}.")
    return root.joinpath(*parts)


def _copy(source: BinaryIO, target: Path, remaining: int) -> int:
    target.parent.mkdir(parents=True, exist_ok=True)
    with target.open("xb") as output:
        while chunk := source.read(1024 * 1024):
            remaining -= len(chunk)
            if remaining < 0:
                raise FirmwarePackageError("The firmware package exceeds 256 MiB.")
            output.write(chunk)
    return remaining


def _application(source: BinaryIO, name: str, root: Path) -> None:
    """Wrap a standalone ESP-IDF application using the project's standard app layout."""
    data = source.read(MAX_FLASH + 1)
    chip = {0: "esp32", 9: "esp32s3"}.get(int.from_bytes(data[12:14], "little"))
    if (len(data) > MAX_FLASH or not chip or data[:1] != b"\xe9"
            or data[32:36] != b"\x32\x54\xcd\xab"):
        raise FirmwarePackageError("Choose an ESP32 or ESP32-S3 application BIN, or a ZIP with a manifest for other images.")
    try:
        image = LoadFirmwareImage(chip, data)
        if image.checksum != image.calculate_checksum():
            raise FirmwarePackageError("Application checksum mismatch.")
        if image.append_digest:
            if image.stored_digest != image.calc_digest or len(data) != image.data_length + 32:
                raise FirmwarePackageError("Application SHA-256 mismatch or unexpected trailing data.")
    except (FatalError, struct.error, IndexError) as exc:
        raise FirmwarePackageError("Invalid or incomplete application BIN.") from exc
    (root / "firmware.bin").write_bytes(data)
    (root / MANIFEST).write_text(json.dumps({
        "name": Path(name).stem,
        "chip": chip,
        "application_only": True,
        "erase_all": False,
        "parts": [{"address": "0x10000", "file": "firmware.bin"}],
    }, indent=2), encoding="utf-8")


def _unpack(files: list[tuple[str, BinaryIO]], root: Path) -> None:
    remaining = MAX_BYTES
    if len(files) == 1 and files[0][0].lower().endswith(".bin"):
        _application(files[0][1], files[0][0], root)
    elif len(files) == 1 and files[0][0].lower().endswith(".zip"):
        archive = files[0][1]
        if archive.seek(0, 2) > MAX_BYTES:
            raise FirmwarePackageError("The firmware ZIP exceeds 256 MiB.")
        archive.seek(0)
        with zipfile.ZipFile(archive) as package:
            if len(package.infolist()) > MAX_ENTRIES:
                raise FirmwarePackageError("Too many files in the firmware ZIP.")
            for entry in package.infolist():
                target = _target(root, entry.filename.removesuffix("/"))
                if stat.S_ISLNK(entry.external_attr >> 16) or entry.flag_bits & 1:
                    raise FirmwarePackageError("Firmware ZIPs must not contain links or encrypted files.")
                if entry.is_dir():
                    continue
                if entry.file_size > remaining:
                    raise FirmwarePackageError("The expanded ZIP exceeds 256 MiB.")
                with package.open(entry) as source:
                    remaining = _copy(source, target, remaining)
    else:
        if len(files) > MAX_ENTRIES:
            raise FirmwarePackageError("Too many files in the firmware folder.")
        for name, source in files:
            remaining = _copy(source, _target(root, name), remaining)


def import_package(files: list[tuple[str, BinaryIO]], library: Path) -> tuple[FirmwarePackage, bool]:
    """Publish only the manifest and referenced images. Return the package and whether it was new."""
    library = library.expanduser().resolve()
    if not library.is_dir():
        raise FirmwarePackageError(f"Choose an existing library directory. Cannot open {library}")
    try:
        with tempfile.TemporaryDirectory(dir=library, prefix=".devicebreeder-import-") as tmp:
            source = Path(tmp) / "source"
            source.mkdir()
            _unpack(files, source)
            manifests = [m for m in source.rglob(MANIFEST) if m.is_file() and "__MACOSX" not in m.parts]
            if len(manifests) != 1:
                raise FirmwarePackageError(f"Expected one {MANIFEST} with its binaries. Found {len(manifests)}.")
            manifest = manifests[0]
            raw = _load_manifest_dict(manifest)
            if not raw.get("name"):
                raw["name"] = manifest.parent.name if manifest.parent != source else Path(files[0][0]).stem
                manifest.write_text(json.dumps(raw, indent=2), encoding="utf-8")
            package = load_firmware_package(manifest, local_only=True)
            folder = re.sub(r"[^A-Za-z0-9._-]+", "-", package.display_name()).strip("-.")[:80] or "firmware"
            stem = f"{folder}-{package.fingerprint[:16]}"
            # A deleted package can leave a recovery archive in its old folder.
            for index in itertools.count():
                destination = library / (stem if index == 0 else f"{stem}-{index}")
                saved = destination / MANIFEST
                if destination.is_symlink() or saved.is_symlink():
                    raise FirmwarePackageError("The package destination must not be a symbolic link.")
                if not destination.exists():
                    break
                if saved.is_file():
                    existing = load_firmware_package(saved, local_only=True)
                    if existing.fingerprint == package.fingerprint:
                        return existing, False

            ready = Path(tmp) / "ready"
            ready.mkdir()
            images = package.parts + ([package.merged_file] if package.merged_file else [])
            for image in {part.file for part in images}:
                target = ready / image.relative_to(manifest.parent)
                target.parent.mkdir(parents=True, exist_ok=True)
                image.rename(target)
            manifest.rename(ready / MANIFEST)
            ready.rename(destination)
            return load_firmware_package(saved, local_only=True), True
    except FirmwarePackageError:
        raise
    except (OSError, ValueError, zipfile.BadZipFile, zlib.error, RuntimeError, EOFError) as exc:
        raise FirmwarePackageError(f"Could not import firmware: {exc}") from exc
