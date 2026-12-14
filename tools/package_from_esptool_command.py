#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[1]
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))

from devicebreeder.firmware import FirmwarePackageError, parse_esptool_write_flash_command
from devicebreeder.logging_utils import configure_logging


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Create a DeviceBreeder firmware package from an esptool write-flash command")
    parser.add_argument("--name", required=True, help="Firmware package name")
    parser.add_argument("--version", default=None, help="Optional firmware version label")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--command", help="Literal esptool write-flash command")
    group.add_argument("--command-file", help="Text file containing the esptool command")
    parser.add_argument("--out", required=True, help="Output directory for the package")
    parser.add_argument("--chip", default=None, help="Override chip type")
    parser.add_argument("--baud", type=int, default=None, help="Override baud rate")
    parser.add_argument("--before", default=None, help="Override --before reset mode")
    parser.add_argument("--after", default=None, help="Override --after reset mode")
    return parser


def main() -> None:
    configure_logging()
    args = build_parser().parse_args()
    if args.command_file:
        command_text = Path(args.command_file).read_text(encoding="utf-8")
    else:
        command_text = args.command

    try:
        manifest = parse_esptool_write_flash_command(command_text)
    except FirmwarePackageError as exc:
        raise SystemExit(str(exc)) from exc

    manifest["name"] = args.name
    if args.version is not None:
        manifest["version"] = args.version
    if args.chip is not None:
        manifest["chip"] = args.chip
    if args.baud is not None:
        manifest["baud_rate"] = args.baud
    if args.before is not None:
        manifest["before"] = args.before
    if args.after is not None:
        manifest["after"] = args.after

    out_dir = Path(args.out).expanduser().resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    rewritten_parts: list[dict[str, str]] = []
    for part in manifest.get("parts", []):
        src = Path(part["file"]).expanduser().resolve()
        if not src.exists():
            raise SystemExit(f"File not found: {src}")
        dest = out_dir / src.name
        shutil.copy2(src, dest)
        rewritten_parts.append({"address": part["address"], "file": dest.name})
    manifest["parts"] = rewritten_parts

    manifest_path = out_dir / "devicebreeder-package.json"
    manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print(json.dumps({"manifest_path": str(manifest_path), "part_count": len(rewritten_parts), "manifest": manifest}, indent=2))


if __name__ == "__main__":
    main()
