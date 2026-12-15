from __future__ import annotations

import json
import configparser
import logging
import re
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path
from shutil import which
from typing import Any

from .firmware import FirmwarePackageError, load_firmware_package, normalize_address, normalize_chip_name, parse_esptool_write_flash_command

logger = logging.getLogger(__name__)

_CHIP_RE = re.compile(r"(?<![a-z0-9])esp32(?:[-_]?(?:s2|s3|c2|c3|c6|h2|p4))?(?:beta2?)?(?![a-z0-9])", re.IGNORECASE)
_ENV_SECTION_RE = re.compile(r"^\s*\[env:([^\]]+)\]\s*$", re.MULTILINE)
_DEFAULT_ENVS_RE = re.compile(r"^\s*default_envs\s*=\s*(.+)$", re.MULTILINE)


@dataclass(slots=True)
class PlatformioPackageRequest:
    project_dir: Path
    environment: str | None
    name: str
    version: str | None
    output_dir: Path | None
    chip: str | None = None
    baud_rate: int | None = None
    before: str | None = None
    after: str | None = None
    skip_flashed: bool | None = None
    erase_all: bool | None = None


@dataclass(slots=True)
class PlatformioPackageResult:
    manifest_path: Path
    package: dict[str, Any]
    discovery_source: str


def create_package_from_platformio_project(request: PlatformioPackageRequest) -> PlatformioPackageResult:
    project_dir = _normalize_project_dir(request.project_dir)
    environment = (request.environment or "").strip() or _detect_platformio_environment(project_dir)
    project_dir = _normalize_project_dir(project_dir, environment=environment)
    output_dir = request.output_dir.expanduser().resolve() if request.output_dir is not None else _default_output_dir(request.name)
    if environment in {".", ".."} or "/" in environment or "\\" in environment or ":" in environment:
        raise FirmwarePackageError("Choose one PlatformIO environment name.")
    build_dir = project_dir / ".pio" / "build" / environment
    if not build_dir.exists():
        raise FirmwarePackageError(f"Build directory not found: {build_dir}")

    recipe = discover_platformio_upload_recipe(project_dir=project_dir, build_dir=build_dir, environment=environment)
    requested_chip = normalize_chip_name(request.chip)
    recipe_chip = normalize_chip_name(recipe.get("chip"))
    if requested_chip and recipe_chip and requested_chip != recipe_chip:
        raise FirmwarePackageError(f"Selected chip {requested_chip} conflicts with build target {recipe_chip}.")
    target_chip = requested_chip or recipe_chip
    if target_chip and not recipe_chip:
        recipe = _finalize_discovered_recipe(recipe={**recipe, "chip": target_chip}, project_dir=project_dir, build_dir=build_dir)
    parts = recipe.get("parts") or []
    if not parts:
        raise FirmwarePackageError(f"Unable to discover flash parts for environment '{environment}' in {build_dir}")

    output_dir.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output_dir.parent, prefix=".devicebreeder-import-") as tmp:
        staging = Path(tmp) / "package"
        staging.mkdir()
        rewritten_parts: list[dict[str, str]] = []
        copied_names: set[str] = set()

        for part in parts:
            source = Path(str(part["file"])).expanduser().resolve()
            if not source.is_file():
                raise FirmwarePackageError(f"Flash part file not found: {source}")

            destination = staging / source.name
            suffix = 1
            while destination.name.casefold() in copied_names:
                destination = staging / f"{source.stem}_{suffix}{source.suffix}"
                suffix += 1
            shutil.copy2(source, destination)
            copied_names.add(destination.name.casefold())
            rewritten_parts.append({"address": normalize_address(str(part["address"])), "file": destination.name})

        manifest = {
            "name": request.name,
            "version": request.version,
            "chip": target_chip or "auto",
            "baud_rate": int(request.baud_rate or recipe.get("baud_rate") or 921600),
            "before": request.before or recipe.get("before") or "default-reset",
            "after": request.after or recipe.get("after") or "hard-reset",
            "skip_flashed": request.skip_flashed if request.skip_flashed is not None else recipe.get("skip_flashed", False),
            "erase_all": request.erase_all if request.erase_all is not None else recipe.get("erase_all", False),
            "extra_esptool_args": list(recipe.get("extra_esptool_args") or []),
            "parts": rewritten_parts,
            "source_environment": environment,
            "source_project_dir": str(project_dir),
        }

        manifest_path = staging / "devicebreeder-package.json"
        manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
        package = load_firmware_package(manifest_path, local_only=True)
        # Preserve older versions and unrelated output files on every failure.
        if output_dir.exists() and any(output_dir.iterdir()):
            current = output_dir / manifest_path.name
            if not current.is_file() or load_firmware_package(current, local_only=True).fingerprint != package.fingerprint:
                output_dir = output_dir.with_name(f"{output_dir.name}-{package.fingerprint[:16]}")
        manifest_path = output_dir / manifest_path.name
        if output_dir.is_symlink():
            raise FirmwarePackageError("The package destination must not be a symbolic link.")
        if output_dir.exists() and any(output_dir.iterdir()):
            if load_firmware_package(manifest_path, local_only=True).fingerprint != package.fingerprint:
                raise FirmwarePackageError("Output package changed. Choose another output directory.")
        else:
            staging.replace(output_dir)
    package = load_firmware_package(manifest_path)
    package.source_environment = environment
    package.source_project_dir = project_dir
    logger.info(
        "created package from platformio project",
        extra={
            "event": "package_create",
            "project_dir": str(project_dir),
            "environment": environment,
            "output_dir": str(output_dir),
            "part_count": len(rewritten_parts),
            "source": recipe.get("source"),
        },
    )
    return PlatformioPackageResult(
        manifest_path=manifest_path,
        package=package.to_dict(),
        discovery_source=str(recipe.get("source") or "unknown"),
    )


def _detect_platformio_environment(project_dir: Path) -> str:
    build_root = project_dir / ".pio" / "build"
    build_envs: list[str] = []
    if build_root.exists():
        build_envs = sorted(
            candidate.name
            for candidate in build_root.iterdir()
            if candidate.is_dir() and not candidate.name.startswith(".")
        )

    ini_path = project_dir / "platformio.ini"
    ini_text = ini_path.read_text(encoding="utf-8", errors="replace") if ini_path.exists() else ""
    if ini_text:
        default_env_match = _DEFAULT_ENVS_RE.search(ini_text)
        if default_env_match:
            default_candidates = [item.strip() for item in re.split(r"[,\s]+", default_env_match.group(1)) if item.strip()]
            for env in default_candidates:
                if not build_envs or env in build_envs:
                    return env

        ini_envs = [item.strip() for item in _ENV_SECTION_RE.findall(ini_text) if item.strip()]
        if build_envs:
            for env in ini_envs:
                if env in build_envs:
                    return env
        if ini_envs:
            return ini_envs[0]

    if build_envs:
        return build_envs[0]

    raise FirmwarePackageError(
        f"Unable to determine PlatformIO environment for {project_dir}. "
        "Build once first or pass an explicit environment."
    )


def _default_output_dir(name: str) -> Path:
    safe_name = re.sub(r"[^A-Za-z0-9._-]+", "-", name).strip("-.") or "firmware-package"
    return (Path.cwd() / safe_name).resolve()


def _normalize_project_dir(project_dir: Path, environment: str | None = None) -> Path:
    resolved = project_dir.expanduser().resolve()
    if _looks_like_platformio_project_dir(resolved, environment=environment):
        return resolved
    deduped = _dedupe_repeated_tail_dir(resolved)
    if deduped != resolved and _looks_like_platformio_project_dir(deduped, environment=environment):
        logger.info(
            "normalized duplicated project path",
            extra={"event": "package_project_dir_normalized", "from": str(resolved), "to": str(deduped), "environment": environment},
        )
        return deduped
    return resolved


def _dedupe_repeated_tail_dir(path: Path) -> Path:
    current = path
    while current.parent != current and current.name and current.parent.name and current.name.lower() == current.parent.name.lower():
        current = current.parent
    return current


def _looks_like_platformio_project_dir(project_dir: Path, environment: str | None = None) -> bool:
    if (project_dir / "platformio.ini").exists():
        return True
    build_root = project_dir / ".pio" / "build"
    if build_root.exists():
        return True
    if environment:
        if (build_root / environment).exists():
            return True
    return False


def discover_platformio_upload_recipe(*, project_dir: Path, build_dir: Path, environment: str) -> dict[str, Any]:
    strategies = [
        _discover_from_known_recipe_files,
        _discover_from_idedata_json,
        _discover_from_platformio_envdump,
        _discover_from_build_artifacts,
    ]
    errors: list[str] = []

    for strategy in strategies:
        try:
            recipe = strategy(project_dir=project_dir, build_dir=build_dir, environment=environment)
        except FirmwarePackageError as exc:
            errors.append(str(exc))
            continue
        if recipe:
            recipe = _finalize_discovered_recipe(recipe=recipe, project_dir=project_dir, build_dir=build_dir)
        if recipe and recipe.get("parts"):
            recipe.setdefault("source", strategy.__name__)
            return recipe

    joined = " | ".join(errors) if errors else "no discovery strategy succeeded"
    raise FirmwarePackageError(f"Unable to discover PlatformIO upload recipe: {joined}")


def _discover_from_known_recipe_files(*, project_dir: Path, build_dir: Path, environment: str) -> dict[str, Any]:
    del project_dir, environment
    for filename in ("flasher_args.json", "flash_args", "flash_project_args", "upload_args", "upload_flags.json"):
        candidate = build_dir / filename
        if not candidate.exists():
            continue
        if candidate.suffix == ".json":
            recipe = _parse_recipe_json(candidate)
        else:
            recipe = _parse_recipe_text(candidate)
        if recipe.get("parts"):
            recipe["source"] = str(candidate)
            return recipe
    raise FirmwarePackageError("No known PlatformIO recipe files found.")


def _discover_from_idedata_json(*, project_dir: Path, build_dir: Path, environment: str) -> dict[str, Any]:
    del environment
    candidate = build_dir / "idedata.json"
    if not candidate.exists():
        raise FirmwarePackageError("idedata.json not found.")

    raw = json.loads(candidate.read_text(encoding="utf-8"))
    recipe = _extract_recipe_from_structure(raw, base_dir=build_dir)
    if recipe.get("parts"):
        recipe["chip"] = _infer_chip(project_dir=project_dir, build_dir=build_dir) or recipe.get("chip", "auto")
        recipe["source"] = str(candidate)
        return recipe
    raise FirmwarePackageError("idedata.json did not contain usable flash images.")


def _discover_from_platformio_envdump(*, project_dir: Path, build_dir: Path, environment: str) -> dict[str, Any]:
    commands: list[list[str]] = []
    if which("pio"):
        commands.append(["pio", "run", "-d", str(project_dir), "-e", environment, "-t", "envdump", "--json-output"])
    if which("platformio"):
        commands.append(["platformio", "run", "-d", str(project_dir), "-e", environment, "-t", "envdump", "--json-output"])

    if not commands:
        raise FirmwarePackageError("PlatformIO CLI not installed.")

    for command in commands:
        completed = subprocess.run(command, capture_output=True, text=True, check=False)
        if completed.returncode != 0 or not completed.stdout.strip():
            continue
        try:
            payload = json.loads(completed.stdout)
        except json.JSONDecodeError:
            continue
        recipe = _extract_recipe_from_structure(payload, base_dir=build_dir)
        if recipe.get("parts"):
            recipe["source"] = "platformio-envdump"
            return recipe
    raise FirmwarePackageError("PlatformIO envdump did not expose flash parts.")


def _discover_from_build_artifacts(*, project_dir: Path, build_dir: Path, environment: str) -> dict[str, Any]:
    del environment
    firmware = _first_existing(build_dir / "firmware.bin", build_dir / "application.bin")
    if firmware is None:
        raise FirmwarePackageError(f"firmware.bin not found in {build_dir}")

    chip = _infer_chip(project_dir=project_dir, build_dir=build_dir)
    normalized_chip = normalize_chip_name(chip)
    bootloader = _first_existing(build_dir / "bootloader.bin")
    partitions = _first_existing(build_dir / "partitions.bin", build_dir / "partition-table.bin")
    boot_app0 = _find_boot_app0(project_dir=project_dir, build_dir=build_dir) if normalized_chip in {"esp32", "esp32s3"} else None

    bootloader_address = "0x00000000" if normalized_chip == "esp32s3" else "0x00001000"
    parts: list[dict[str, str]] = []
    if bootloader is not None:
        parts.append({"address": bootloader_address, "file": str(bootloader)})
    if partitions is not None:
        parts.append({"address": "0x00008000", "file": str(partitions)})
    if boot_app0 is not None:
        parts.append({"address": "0x0000e000", "file": str(boot_app0)})
    parts.append({"address": "0x00010000", "file": str(firmware)})

    if not parts:
        raise FirmwarePackageError("No flash artifacts discovered.")

    return {
        "chip": chip or "auto",
        "baud_rate": 921600,
        "before": "default-reset",
        "after": "hard-reset",
        "skip_flashed": False,
        "erase_all": False,
        "extra_esptool_args": [],
        "parts": parts,
        "source": "build-artifact-fallback",
    }


def _parse_recipe_json(path: Path) -> dict[str, Any]:
    raw = json.loads(path.read_text(encoding="utf-8"))
    recipe = _extract_recipe_from_structure(raw, base_dir=path.parent)
    if recipe.get("parts"):
        return recipe
    raise FirmwarePackageError(f"No flash parts found in {path}")


def _parse_recipe_text(path: Path) -> dict[str, Any]:
    text = path.read_text(encoding="utf-8", errors="replace")
    stripped = text.strip()
    if not stripped:
        raise FirmwarePackageError(f"Empty recipe file: {path}")

    if "write-flash" in stripped:
        manifest = parse_esptool_write_flash_command(stripped)
    else:
        manifest = parse_esptool_write_flash_command(f"python -m esptool write-flash {stripped.replace(chr(10), ' ')}")

    parts = [{"address": item["address"], "file": str((path.parent / item["file"]).resolve())} for item in manifest.get("parts", [])]
    return {
        "chip": manifest.get("chip") or "auto",
        "baud_rate": manifest.get("baud_rate") or 921600,
        "before": manifest.get("before") or "default-reset",
        "after": manifest.get("after") or "hard-reset",
        "skip_flashed": bool(manifest.get("skip_flashed", False)),
        "erase_all": bool(manifest.get("erase_all", False)),
        "extra_esptool_args": list(manifest.get("extra_esptool_args", [])),
        "parts": parts,
    }


def _extract_recipe_from_structure(raw: Any, *, base_dir: Path) -> dict[str, Any]:
    parts: list[dict[str, str]] = []
    extra_args: list[str] = []
    application_offset_raw = _extract_first_text(raw, ("application_offset", "app_offset", "firmware_offset"))
    application_offset = normalize_address(application_offset_raw) if application_offset_raw else None
    metadata: dict[str, Any] = {
        "chip": _extract_chip_hint(raw) or "auto",
        "baud_rate": _extract_first_numeric(raw, ("baud_rate", "UPLOAD_SPEED", "monitor_speed")) or 921600,
        "before": _extract_first_text(raw, ("before", "reset_before")) or "default-reset",
        "after": _extract_first_text(raw, ("after", "reset_after")) or "hard-reset",
        "skip_flashed": _extract_first_bool(raw, ("skip_flashed", "skip")) or False,
        "erase_all": _extract_first_bool(raw, ("erase_all", "erase")) or False,
        "application_offset": application_offset,
    }

    candidate_parts = _recursive_collect_parts(raw, base_dir=base_dir)
    if candidate_parts:
        parts.extend(candidate_parts)

    if application_offset:
        firmware = _find_firmware_image(raw, base_dir=base_dir)
        if firmware is not None:
            parts.append({"address": application_offset, "file": str(firmware)})

    write_flash_args = _recursive_find_value(raw, {"write_flash_args", "upload_flags", "extra_esptool_args"})
    if isinstance(write_flash_args, list):
        args = iter(map(str, write_flash_args))
        for item in args:
            if item in {"--flash-mode", "--flash-size", "--flash-freq"}:
                extra_args.extend([item, next(args, "")])
            elif item in {"--erase-all", "-e"}:
                raise ValueError("Use the explicit erase_all field instead of embedding an erase flag.")
            elif item in {"--skip-flashed", "-s"}:
                metadata["skip_flashed"] = True
            elif item.startswith("-"):
                extra_args.append(item)

    metadata["parts"] = _dedupe_parts(parts)
    metadata["extra_esptool_args"] = extra_args
    return metadata


def _recursive_collect_parts(raw: Any, *, base_dir: Path) -> list[dict[str, str]]:
    parts: list[dict[str, str]] = []
    if isinstance(raw, dict):
        for key, value in raw.items():
            lowered = str(key).lower()
            if lowered in {"flash_files", "parts", "flash_images", "images", "segments"}:
                parts.extend(_parts_from_candidate(value, base_dir=base_dir))
            elif lowered in {"bootloader", "partition_table", "partitions", "app", "application"} and isinstance(value, dict):
                part = _part_from_mapping(value, base_dir=base_dir)
                if part:
                    parts.append(part)
            else:
                parts.extend(_recursive_collect_parts(value, base_dir=base_dir))
    elif isinstance(raw, list):
        for item in raw:
            parts.extend(_recursive_collect_parts(item, base_dir=base_dir))
    return parts


def _parts_from_candidate(value: Any, *, base_dir: Path) -> list[dict[str, str]]:
    if isinstance(value, dict):
        parts: list[dict[str, str]] = []
        if {"offset", "file"} <= set(value.keys()) or {"address", "path"} <= set(value.keys()):
            part = _part_from_mapping(value, base_dir=base_dir)
            return [part] if part else []
        for address, file_value in value.items():
            if isinstance(file_value, (str, Path)):
                parts.append({"address": normalize_address(str(address)), "file": str(_resolve_candidate_path(base_dir, str(file_value)))})
            elif isinstance(file_value, dict):
                part = _part_from_mapping({"address": address, **file_value}, base_dir=base_dir)
                if part:
                    parts.append(part)
        return parts
    if isinstance(value, list):
        parts = []
        for item in value:
            if isinstance(item, dict):
                part = _part_from_mapping(item, base_dir=base_dir)
                if part:
                    parts.append(part)
            elif isinstance(item, (list, tuple)) and len(item) == 2:
                parts.append({"address": normalize_address(str(item[0])), "file": str(_resolve_candidate_path(base_dir, str(item[1])))})
        return parts
    return []


def _part_from_mapping(value: dict[str, Any], *, base_dir: Path) -> dict[str, str] | None:
    address = value.get("address", value.get("offset"))
    file_value = value.get("file") or value.get("path") or value.get("image")
    if address is None or file_value is None:
        return None
    return {"address": normalize_address(str(address)), "file": str(_resolve_candidate_path(base_dir, str(file_value)))}


def _dedupe_parts(parts: list[dict[str, str]]) -> list[dict[str, str]]:
    seen: set[tuple[str, str]] = set()
    deduped: list[dict[str, str]] = []
    for part in parts:
        normalized = (normalize_address(str(part["address"])), str(Path(str(part["file"])).expanduser().resolve()))
        if normalized in seen:
            continue
        seen.add(normalized)
        deduped.append({"address": normalized[0], "file": normalized[1]})
    deduped.sort(key=lambda item: int(item["address"], 16))
    return deduped


def _recursive_find_value(raw: Any, keys: set[str]) -> Any:
    lowered_keys = {key.lower() for key in keys}
    if isinstance(raw, dict):
        for key, value in raw.items():
            if str(key).lower() in lowered_keys:
                return value
            found = _recursive_find_value(value, keys)
            if found is not None:
                return found
    elif isinstance(raw, list):
        for item in raw:
            found = _recursive_find_value(item, keys)
            if found is not None:
                return found
    return None


def _extract_first_text(raw: Any, keys: tuple[str, ...]) -> str | None:
    value = _recursive_find_value(raw, set(keys))
    if value is None:
        return None
    return str(value)


def _extract_first_numeric(raw: Any, keys: tuple[str, ...]) -> int | None:
    value = _recursive_find_value(raw, set(keys))
    if value is None:
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _extract_first_bool(raw: Any, keys: tuple[str, ...]) -> bool | None:
    value = _recursive_find_value(raw, set(keys))
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        lowered = value.strip().lower()
        if lowered in {"1", "true", "yes", "on"}:
            return True
        if lowered in {"0", "false", "no", "off"}:
            return False
    return None


def _extract_chip_hint(raw: Any) -> str | None:
    texts: list[str] = []

    def collect(value: Any) -> None:
        if isinstance(value, dict):
            for nested in value.values():
                collect(nested)
        elif isinstance(value, list):
            for nested in value:
                collect(nested)
        elif isinstance(value, str):
            texts.append(value)

    collect(raw)
    candidates: list[str] = []
    for text in texts:
        for match in _CHIP_RE.finditer(text):
            normalized = normalize_chip_name(match.group(0))
            if normalized:
                candidates.append(normalized)
    for candidate in candidates:
        if candidate != "esp32":
            return candidate
    if candidates:
        return candidates[0]
    return None


def _infer_chip(*, project_dir: Path, build_dir: Path) -> str | None:
    idedata = build_dir / "idedata.json"
    build_hint = None
    if idedata.exists():
        text = idedata.read_text(encoding="utf-8", errors="replace")
        try:
            raw = json.loads(text)
        except json.JSONDecodeError:
            raw = text
        explicit = _recursive_find_value(raw, {"mcu", "chip", "board_build.mcu"})
        if hint := _extract_chip_hint(explicit):
            return hint
        build_hint = _extract_chip_hint(raw)
        # ARDUINO_ARCH_ESP32 alone describes both families, not the actual MCU.
        if build_hint and build_hint != "esp32":
            return build_hint
    ini = project_dir / "platformio.ini"
    if ini.exists():
        config = configparser.ConfigParser(interpolation=None, strict=False)
        try:
            config.read(ini, encoding="utf-8")
            # Only inspect the selected environment; another environment may target a different chip.
            for section in (f"env:{build_dir.name}", "env"):
                if config.has_section(section):
                    values = dict(config.items(section))
                    for key in ("board_build.mcu", "board"):
                        if key == "board" and values.get(key, "").strip() in {"esp32dev", "nodemcu-32s", "esp-wrover-kit", "esp32doit-devkit-v1"}:
                            return "esp32"
                        if hint := _extract_chip_hint(values.get(key, "")):
                            return hint
        except configparser.Error:
            pass
    if hint := _extract_chip_hint(build_dir.name):
        return hint
    return build_hint


def _find_firmware_image(raw: Any, *, base_dir: Path) -> Path | None:
    direct = _first_existing(base_dir / "firmware.bin", base_dir / "application.bin")
    if direct is not None:
        return direct.resolve()

    for key in ("firmware_path", "application_path", "app_path", "prog_path"):
        value = _recursive_find_value(raw, {key})
        if not isinstance(value, str):
            continue
        candidate = _resolve_candidate_path(base_dir, value)
        if candidate.suffix.lower() == ".elf":
            sibling = candidate.with_suffix(".bin")
            if sibling.exists():
                return sibling.resolve()
        if candidate.suffix.lower() == ".bin" and candidate.exists():
            return candidate.resolve()

    discovered: list[Path] = []

    def collect_strings(value: Any) -> None:
        if isinstance(value, dict):
            for nested in value.values():
                collect_strings(nested)
        elif isinstance(value, list):
            for nested in value:
                collect_strings(nested)
        elif isinstance(value, str):
            lowered = value.lower().replace("\\", "/")
            if lowered.endswith("/firmware.bin") or lowered.endswith("/application.bin") or lowered.endswith("firmware.bin") or lowered.endswith("application.bin"):
                discovered.append(_resolve_candidate_path(base_dir, value))

    collect_strings(raw)
    for candidate in discovered:
        if candidate.exists():
            return candidate.resolve()

    return None


def _find_boot_app0(*, project_dir: Path, build_dir: Path) -> Path | None:
    direct_candidates = [
        build_dir / "boot_app0.bin",
        project_dir / "boot_app0.bin",
        project_dir / "tools" / "boot_app0.bin",
    ]
    found = _first_existing(*direct_candidates)
    if found is not None:
        return found.resolve()

    platformio_root = Path.home() / ".platformio" / "packages"
    if platformio_root.exists():
        for candidate in platformio_root.rglob("boot_app0.bin"):
            return candidate.resolve()
    return None


def _finalize_discovered_recipe(*, recipe: dict[str, Any], project_dir: Path, build_dir: Path) -> dict[str, Any]:
    finalized = dict(recipe)
    parts = [dict(part) for part in recipe.get("parts", []) if isinstance(part, dict)]
    if not parts:
        finalized["parts"] = []
        return finalized

    inferred_chip = normalize_chip_name(_infer_chip(project_dir=project_dir, build_dir=build_dir))
    recipe_chip = normalize_chip_name(str(finalized.get("chip"))) if finalized.get("chip") is not None else None
    normalized_chip = recipe_chip or inferred_chip
    finalized["chip"] = normalized_chip or finalized.get("chip") or "auto"

    if not any(_is_firmware_image(part.get("file")) for part in parts):
        firmware = _first_existing(build_dir / "firmware.bin", build_dir / "application.bin")
        if firmware is not None:
            firmware_offset = finalized.get("application_offset") or "0x00010000"
            parts.append({"address": normalize_address(str(firmware_offset)), "file": str(firmware.resolve())})

    if normalized_chip == "esp32s3":
        _normalize_esp32s3_parts(parts=parts, project_dir=project_dir, build_dir=build_dir, application_offset=finalized.get("application_offset"))
    elif normalized_chip == "esp32" and not any(_is_file_named(part.get("file"), "boot_app0.bin") for part in parts):
        boot_app0 = _find_boot_app0(project_dir=project_dir, build_dir=build_dir)
        if boot_app0 is not None:
            parts.append({"address": "0x0000e000", "file": str(boot_app0.resolve())})

    for part in parts:
        source = Path(part["file"])
        if not source.is_file() and source.name == "boot_app0.bin":
            local_boot = _find_boot_app0(project_dir=project_dir, build_dir=build_dir)
            if local_boot is None:
                raise FirmwarePackageError(
                    f"The build requires boot_app0.bin. Put the matching framework file in {build_dir} "
                    "or rebuild this environment locally. No package was saved."
                )
            part["file"] = str(local_boot)
    finalized["parts"] = _dedupe_parts(parts)
    return finalized


def _is_file_named(file_value: Any, expected_name: str) -> bool:
    if not isinstance(file_value, (str, Path)):
        return False
    return Path(str(file_value)).name.lower() == expected_name.lower()


def _is_firmware_image(file_value: Any) -> bool:
    if not isinstance(file_value, (str, Path)):
        return False
    filename = Path(str(file_value)).name.lower()
    return filename in {"firmware.bin", "application.bin"}


def _normalize_esp32s3_parts(*, parts: list[dict[str, str]], project_dir: Path, build_dir: Path, application_offset: Any) -> None:
    def normalized_address(value: Any) -> str | None:
        if value is None:
            return None
        try:
            return normalize_address(str(value))
        except Exception:
            return None

    has_zero_bootloader = any(
        _is_file_named(part.get("file"), "bootloader.bin") and normalized_address(part.get("address")) == "0x00000000"
        for part in parts
    )
    if not has_zero_bootloader:
        for part in parts:
            if _is_file_named(part.get("file"), "bootloader.bin") and normalized_address(part.get("address")) == "0x00001000":
                part["address"] = "0x00000000"
                has_zero_bootloader = True
                break

    if not any(_is_file_named(part.get("file"), "boot_app0.bin") for part in parts):
        boot_app0 = _find_boot_app0(project_dir=project_dir, build_dir=build_dir)
        if boot_app0 is not None:
            parts.append({"address": "0x0000e000", "file": str(boot_app0.resolve())})

    if not any(_is_firmware_image(part.get("file")) for part in parts):
        firmware = _first_existing(build_dir / "firmware.bin", build_dir / "application.bin")
        if firmware is not None:
            offset = normalize_address(str(application_offset)) if application_offset is not None else "0x00010000"
            parts.append({"address": offset, "file": str(firmware.resolve())})


def _resolve_candidate_path(base_dir: Path, raw: str) -> Path:
    # Metadata shipped with a build often points at the original build machine.
    # Prefer the selected environment's own files over stale absolute paths.
    normalized = raw.replace("\\", "/")
    path = Path(normalized).expanduser()
    if "/.pio/build/" in normalized:
        environment, _, relative = normalized.split("/.pio/build/", 1)[1].partition("/")
        if environment != base_dir.name:
            raise FirmwarePackageError(f"Recipe points at environment {environment}, expected {base_dir.name}.")
        return (base_dir / relative).resolve()
    if path.is_absolute() or re.match(r"^[a-zA-Z]:/", normalized):
        local = base_dir / path.name
        if local.is_file():
            return local.resolve()
        if path.is_absolute():
            return path
        return local.resolve()
    for parent in (base_dir, *list(base_dir.parents)[:3]):
        candidate = (parent / path).resolve()
        if candidate.is_file():
            return candidate
    return (base_dir / path).resolve()


def _first_existing(*paths: Path) -> Path | None:
    for path in paths:
        if path.exists():
            return path
    return None
