#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[1]
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))

from devicebreeder.logging_utils import configure_logging
from devicebreeder.platformio_package import PlatformioPackageRequest, create_package_from_platformio_project


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Create a DeviceBreeder firmware package from a PlatformIO project")
    parser.add_argument("--project-dir", required=True, help="Path to the PlatformIO project")
    parser.add_argument("--env", default=None, help="PlatformIO environment name (optional; auto-detected when omitted)")
    parser.add_argument("--out", default=None, help="Output directory for the DeviceBreeder package (optional; defaults to current directory/<name>)")
    parser.add_argument("--name", required=True, help="Firmware package name")
    parser.add_argument("--version", default=None, help="Optional firmware version label")
    parser.add_argument("--chip", default=None, help="Override target chip")
    parser.add_argument("--baud-rate", type=int, default=None, help="Override default baud rate")
    parser.add_argument("--before", default=None, help="Override esptool --before value")
    parser.add_argument("--after", default=None, help="Override esptool --after value")
    parser.add_argument("--skip-flashed", action="store_true", help="Force esptool --skip-flashed in the manifest")
    parser.add_argument("--erase-all", action="store_true", help="Force esptool --erase-all in the manifest")
    return parser


def main() -> None:
    configure_logging()
    args = build_parser().parse_args()
    result = create_package_from_platformio_project(
        PlatformioPackageRequest(
            project_dir=Path(args.project_dir),
            environment=args.env,
            name=args.name,
            version=args.version,
            output_dir=Path(args.out) if args.out else None,
            chip=args.chip,
            baud_rate=args.baud_rate,
            before=args.before,
            after=args.after,
            skip_flashed=True if args.skip_flashed else None,
            erase_all=True if args.erase_all else None,
        )
    )
    print(json.dumps({"manifest_path": str(result.manifest_path), "source": result.discovery_source, "package": result.package}, indent=2))


if __name__ == "__main__":
    main()
