from __future__ import annotations

import hashlib
import json
import logging
import shlex
import sys
import uuid
from pathlib import Path
from typing import Any, Iterable, Sequence

from .models import FirmwarePackage, FirmwarePart, PackageCatalogEntry, PackageValidationResult

logger = logging.getLogger(__name__)


class FirmwarePackageError(ValueError):
    """Raised when a firmware package manifest is invalid."""


SUPPORTED_WRITE_FLASH_FLAGS = {
    "--flash-mode",
    "--flash-size",
    "--flash-freq",
    "--no-compress",
    "-u",
    "--erase-all",
    "-e",
    "--skip-flashed",
    "-s",
    "--force",
    "-z",
    "--encrypt",
}

LEGACY_PART_KEYS = ("parts", "images", "flash_files", "flash_images", "segments")


def _normalize_path(base_dir: Path, value: str) -> Path:
    path = Path(value).expanduser()
    if not path.is_absolute():
        path = (base_dir / path).resolve()
    return path


def normalize_address(address: str | int) -> str:
    if isinstance(address, int):
        return f"0x{address:08x}"
    text = str(address).strip()
    if text.lower().startswith("0x"):
        return f"0x{int(text, 16):08x}"
    return f"0x{int(text):08x}"


def normalize_chip_name(chip: str | None) -> str | None:
    if chip is None:
        return None
    cleaned = str(chip).split("(", 1)[0].strip().lower().replace("-", "").replace("_", "").replace(" ", "")
    if not cleaned or cleaned == "auto":
        return None
    aliases = {
        "esp32s2beta": "esp32s2",
        "esp32s3beta2": "esp32s3",
        "esp32c6beta": "esp32c6",
    }
    if cleaned.startswith("esp32s3") and "beta" not in cleaned:
        return "esp32s3"
    # esptool reports classic ESP32 variants such as ESP32-D0WD-V3.
    if cleaned.startswith(("esp32d0", "esp32d2", "esp32s0", "esp32u4", "esp32pic", "esp32wroom", "esp32wrover")):
        return "esp32"
    return aliases.get(cleaned, cleaned)


def chips_compatible(package_chip: str | None, detected_chip: str | None) -> bool:
    normalized_package = normalize_chip_name(package_chip)
    normalized_detected = normalize_chip_name(detected_chip)
    if normalized_package is None or normalized_detected is None:
        return True
    return normalized_package == normalized_detected


def _coerce_parts(parts_raw: Any, base_dir: Path) -> tuple[list[FirmwarePart], list[str], list[str]]:
    parts: list[FirmwarePart] = []
    errors: list[str] = []
    warnings: list[str] = []

    if parts_raw is None:
        return parts, errors, warnings

    items: list[dict[str, Any]] = []
    if isinstance(parts_raw, list):
        for item in parts_raw:
            if isinstance(item, dict):
                items.append(item)
            elif isinstance(item, (list, tuple)) and len(item) == 2:
                items.append({"address": item[0], "file": item[1]})
            else:
                errors.append(f"Unsupported part entry: {item!r}")
    elif isinstance(parts_raw, dict):
        for address, file_value in parts_raw.items():
            items.append({"address": address, "file": file_value})
    else:
        errors.append("Firmware parts must be a list or object.")

    for index, item in enumerate(items):
        address = item.get("address", item.get("offset"))
        file_value = item.get("file") or item.get("path") or item.get("image")
        if address is None or address == "" or not file_value:
            errors.append(f"Part {index} requires an address/offset and a file/path.")
            continue
        try:
            normalized_address = normalize_address(address)
        except Exception:
            errors.append(f"Invalid part address for entry {index}: {address!r}")
            continue
        resolved_file = _normalize_path(base_dir, str(file_value))
        if not resolved_file.exists():
            errors.append(f"Part file not found: {resolved_file}")
            continue
        parts.append(FirmwarePart(address=normalized_address, file=resolved_file))

    if parts:
        parts.sort(key=lambda item: int(item.address, 16))
    return parts, errors, warnings


def _load_manifest_dict(manifest_path: Path) -> dict[str, Any]:
    try:
        raw = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise FirmwarePackageError(f"Invalid JSON in manifest: {manifest_path}") from exc
    except (OSError, UnicodeError) as exc:
        raise FirmwarePackageError(f"Unable to read manifest: {manifest_path}: {exc}") from exc
    if not isinstance(raw, dict):
        raise FirmwarePackageError("Manifest must be a JSON object.")
    return raw


def validate_firmware_package(manifest_path: str | Path) -> PackageValidationResult:
    manifest = Path(manifest_path).expanduser().resolve()
    if not manifest.exists():
        return PackageValidationResult(manifest_path=manifest, ok=False, errors=[f"Manifest not found: {manifest}"])

    try:
        raw = _load_manifest_dict(manifest)
    except FirmwarePackageError as exc:
        return PackageValidationResult(manifest_path=manifest, ok=False, errors=[str(exc)])

    base_dir = manifest.parent
    errors: list[str] = []
    warnings: list[str] = []

    parts_raw = None
    for key in LEGACY_PART_KEYS:
        if raw.get(key) is not None:
            parts_raw = raw.get(key)
            if key != "parts":
                warnings.append(f"Using legacy manifest key '{key}'.")
            break

    parts, part_errors, part_warnings = _coerce_parts(parts_raw, base_dir)
    errors.extend(part_errors)
    warnings.extend(part_warnings)

    merged_raw = raw.get("merged_file") or raw.get("merged")
    if merged_raw is not None:
        if not isinstance(merged_raw, dict):
            errors.append("'merged_file' must be an object when provided.")
        else:
            merged_parts, merged_errors, merged_warnings = _coerce_parts([merged_raw], base_dir)
            errors.extend(merged_errors)
            warnings.extend(merged_warnings)
            if merged_parts:
                parts.extend(merged_parts)

    if not parts:
        errors.append("Manifest must define at least one flash part.")

    baud_rate_raw = raw.get("baud_rate", raw.get("baud", 921600))
    try:
        baud_rate = int(baud_rate_raw)
    except (TypeError, ValueError):
        errors.append(f"Invalid baud rate: {baud_rate_raw!r}")
        baud_rate = 921600

    metadata = {
        "name": str(raw.get("name") or manifest.parent.name),
        "version": str(raw.get("version")) if raw.get("version") is not None else None,
        "chip": str(raw.get("chip") or "auto"),
        "baud_rate": baud_rate,
        "before": str(raw.get("before", raw.get("reset_before", "default-reset"))),
        "after": str(raw.get("after", raw.get("reset_after", "hard-reset"))),
        "erase_all": bool(raw.get("erase_all", raw.get("erase", False))),
        "skip_flashed": bool(raw.get("skip_flashed", raw.get("skip", False))),
        "extra_esptool_args": [str(item) for item in raw.get("extra_esptool_args", raw.get("extra_args", []))],
    }

    return PackageValidationResult(
        manifest_path=manifest,
        ok=not errors,
        errors=errors,
        warnings=warnings,
        parts=parts,
        metadata=metadata,
    )


def load_firmware_package(manifest_path: str | Path) -> FirmwarePackage:
    validation = validate_firmware_package(manifest_path)
    if not validation.ok:
        raise FirmwarePackageError("; ".join(validation.errors))

    metadata = validation.metadata
    manifest = validation.manifest_path
    raw = _load_manifest_dict(manifest)
    base_dir = manifest.parent

    merged_part: FirmwarePart | None = None
    merged_raw = raw.get("merged_file") or raw.get("merged")
    if isinstance(merged_raw, dict):
        merged_parts, _, _ = _coerce_parts([merged_raw], base_dir)
        if merged_parts:
            merged_part = merged_parts[0]

    package = FirmwarePackage(
        manifest_path=manifest,
        name=str(metadata["name"]),
        version=metadata["version"],
        chip=None if metadata["chip"] == "auto" else str(metadata["chip"]),
        baud_rate=int(metadata["baud_rate"]),
        before=str(metadata["before"]),
        after=str(metadata["after"]),
        erase_all=bool(metadata["erase_all"]),
        skip_flashed=bool(metadata["skip_flashed"]),
        extra_esptool_args=[str(item) for item in metadata["extra_esptool_args"]],
        parts=validation.parts if merged_part is None else [part for part in validation.parts if part != merged_part],
        merged_file=merged_part,
        validation_errors=list(validation.errors),
        validation_warnings=list(validation.warnings),
    )
    package.fingerprint = compute_fingerprint(package)
    return package


def package_to_validation(package: FirmwarePackage) -> PackageValidationResult:
    parts = package.parts if package.parts else ([package.merged_file] if package.merged_file else [])
    return PackageValidationResult(
        manifest_path=package.manifest_path,
        ok=not package.validation_errors,
        errors=list(package.validation_errors),
        warnings=list(package.validation_warnings),
        parts=[part for part in parts if part is not None],
        metadata={
            "name": package.name,
            "version": package.version,
            "chip": package.chip or "auto",
            "baud_rate": package.baud_rate,
            "before": package.before,
            "after": package.after,
            "erase_all": package.erase_all,
            "skip_flashed": package.skip_flashed,
            "extra_esptool_args": list(package.extra_esptool_args),
        },
    )


def package_catalog_entry(manifest_path: str | Path) -> PackageCatalogEntry:
    validation = validate_firmware_package(manifest_path)
    metadata = validation.metadata
    fingerprint: str | None = None
    if validation.ok:
        with _suppress_package_error():
            fingerprint = load_firmware_package(manifest_path).fingerprint
    return PackageCatalogEntry(
        manifest_path=validation.manifest_path,
        name=str(metadata.get("name") or validation.manifest_path.parent.name),
        version=metadata.get("version"),
        chip=None if metadata.get("chip") in {None, "auto"} else str(metadata.get("chip")),
        ok=validation.ok,
        errors=list(validation.errors),
        warnings=list(validation.warnings),
        parts=list(validation.parts),
        fingerprint=fingerprint,
    )


class _suppress_package_error:
    def __enter__(self) -> None:
        return None

    def __exit__(self, exc_type, exc, tb) -> bool:
        return exc is not None and issubclass(exc_type, FirmwarePackageError)


def scan_firmware_packages(root_dir: str | Path) -> list[PackageCatalogEntry]:
    root = Path(root_dir).expanduser().resolve()
    if not root.exists():
        raise FirmwarePackageError(f"Package scan directory not found: {root}")

    manifests = sorted(path for path in root.rglob("devicebreeder-package.json") if ".devicebreeder-trash" not in path.parts)
    entries = [package_catalog_entry(manifest) for manifest in manifests]
    entries.sort(key=lambda item: (not item.ok, item.name.lower(), str(item.manifest_path).lower()))
    logger.info(
        "scanned package directory",
        extra={"event": "package_scan", "scan_dir": str(root), "count": len(entries)},
    )
    return entries


def archive_firmware_package(manifest_path: Path, catalog: Iterable[PackageCatalogEntry]) -> Path:
    """Remove a library package reversibly, preserving unrelated/shared files."""
    manifest = manifest_path.resolve()
    if not manifest.is_file():
        raise FirmwarePackageError(f"Manifest not found: {manifest}")
    base_dir = manifest.parent
    shared_files = {
        part.file.resolve()
        for entry in catalog if entry.manifest_path.resolve() != manifest
        for part in entry.parts
    }
    validation = validate_firmware_package(manifest)
    files = {manifest}
    for part in validation.parts:
        file = part.file.resolve()
        if file.is_relative_to(base_dir) and file.is_file() and file not in shared_files:
            files.add(file)
    trash = base_dir / ".devicebreeder-trash"
    if trash.is_symlink():
        raise FirmwarePackageError("Recovery directory must not be a symbolic link.")
    recovery = trash / uuid.uuid4().hex
    moved: list[tuple[Path, Path]] = []
    try:
        recovery.mkdir(parents=True)
        # Move the manifest last so a partial failure leaves the package discoverable.
        for source in sorted(files - {manifest}) + [manifest]:
            destination = recovery / source.relative_to(base_dir)
            destination.parent.mkdir(parents=True, exist_ok=True)
            source.rename(destination)
            moved.append((source, destination))
    except OSError as exc:
        for source, destination in reversed(moved):
            destination.rename(source)
        raise FirmwarePackageError(f"Unable to delete firmware: {exc}") from exc
    return recovery


def compute_fingerprint(package: FirmwarePackage) -> str:
    digest = hashlib.sha256()
    payload = {
        "name": package.name,
        "version": package.version,
        "chip": package.chip,
        "baud_rate": package.baud_rate,
        "before": package.before,
        "after": package.after,
        "erase_all": package.erase_all,
        "skip_flashed": package.skip_flashed,
        "extra_esptool_args": package.extra_esptool_args,
        "parts": [part.to_dict(package.base_dir) for part in package.parts],
        "merged_file": package.merged_file.to_dict(package.base_dir) if package.merged_file else None,
    }
    digest.update(json.dumps(payload, sort_keys=True).encode("utf-8"))

    files: Iterable[Path]
    if package.merged_file is not None:
        files = [package.merged_file.file]
    else:
        files = [part.file for part in package.parts]

    for file_path in files:
        digest.update(file_path.name.encode("utf-8"))
        digest.update(file_path.read_bytes())
    return digest.hexdigest()


def build_esptool_command(
    package: FirmwarePackage,
    *,
    port: str,
    baud_override: int | None = None,
    skip_flashed_override: bool | None = None,
    erase_all_override: bool | None = None,
) -> list[str]:
    baud = str(baud_override or package.baud_rate)
    command: list[str] = [
        sys.executable,
        "-m",
        "esptool",
        "--port",
        port,
        "--baud",
        baud,
        "--before",
        package.before,
        "--after",
        package.after,
    ]
    if chip := normalize_chip_name(package.chip):
        command.extend(["--chip", chip])

    command.append("write-flash")
    if erase_all_override if erase_all_override is not None else package.erase_all:
        command.append("--erase-all")
    if skip_flashed_override if skip_flashed_override is not None else package.skip_flashed:
        command.append("--skip-flashed")
    command.extend(package.extra_esptool_args)

    if package.merged_file is not None:
        command.extend([package.merged_file.address, str(package.merged_file.file)])
    else:
        for part in package.parts:
            command.extend([part.address, str(part.file)])
    return command


def build_probe_command(port: str) -> list[str]:
    return [sys.executable, "-m", "esptool", "--port", port, "read-mac"]


def parse_esptool_write_flash_command(command_text: str) -> dict[str, object]:
    tokens = shlex.split(command_text.replace("\\\n", " "))
    if "write-flash" not in tokens:
        raise FirmwarePackageError("Input does not contain a write-flash command.")

    command_index = tokens.index("write-flash")
    pre = tokens[:command_index]
    post = tokens[command_index + 1 :]

    manifest: dict[str, object] = {
        "name": "imported-firmware",
        "chip": None,
        "baud_rate": 921600,
        "before": "default-reset",
        "after": "hard-reset",
        "erase_all": False,
        "skip_flashed": False,
        "extra_esptool_args": [],
        "parts": [],
    }

    def value_after(flag: str, seq: Sequence[str]) -> str | None:
        if flag in seq:
            index = seq.index(flag)
            if index + 1 < len(seq):
                return seq[index + 1]
        return None

    manifest["chip"] = value_after("--chip", pre) or value_after("-c", pre)
    baud = value_after("--baud", pre) or value_after("-b", pre)
    if baud:
        manifest["baud_rate"] = int(baud)
    before = value_after("--before", pre)
    if before:
        manifest["before"] = before
    after = value_after("--after", pre)
    if after:
        manifest["after"] = after

    parts: list[dict[str, str]] = []
    extra_esptool_args: list[str] = []
    index = 0
    while index < len(post):
        token = post[index]
        if token in {"--erase-all", "-e"}:
            manifest["erase_all"] = True
            index += 1
            continue
        if token in {"--skip-flashed", "-s"}:
            manifest["skip_flashed"] = True
            index += 1
            continue
        if token.startswith("-"):
            extra_esptool_args.append(token)
            if token in {"--flash-mode", "--flash-size", "--flash-freq"} and index + 1 < len(post):
                extra_esptool_args.append(post[index + 1])
                index += 2
            else:
                index += 1
            continue
        if index + 1 >= len(post):
            raise FirmwarePackageError(f"Dangling address without file: {token}")
        address, file_path = post[index], post[index + 1]
        parts.append({"address": normalize_address(address), "file": file_path})
        index += 2

    if not parts:
        raise FirmwarePackageError("No address/file pairs found in write-flash command.")
    manifest["parts"] = parts
    manifest["extra_esptool_args"] = [
        arg
        for arg in extra_esptool_args
        if arg not in SUPPORTED_WRITE_FLASH_FLAGS
        or arg in {"--flash-mode", "--flash-size", "--flash-freq", "--force", "--encrypt", "--no-compress", "-u", "-z"}
    ]
    return manifest
