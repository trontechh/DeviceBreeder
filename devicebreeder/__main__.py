from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import serial
import uvicorn

from .firmware import scan_firmware_packages, validate_firmware_package
from .logging_utils import configure_logging
from .platformio_package import PlatformioPackageRequest, create_package_from_platformio_project


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="DeviceBreeder - local multi-device ESP flashing tool")
    subparsers = parser.add_subparsers(dest="command")

    serve = subparsers.add_parser("serve", help="Run the DeviceBreeder server")
    serve.add_argument("--host", default="127.0.0.1", help="Host interface to bind")
    serve.add_argument("--port", type=int, default=8787, help="HTTP port")
    serve.add_argument("--reload", action="store_true", help="Enable auto-reload for development")

    scan = subparsers.add_parser("scan-packages", help="Scan a directory for firmware packages")
    scan.add_argument("--dir", dest="scan_dir", default=str(Path.cwd()), help="Directory to scan recursively")

    validate = subparsers.add_parser("validate-package", help="Validate a devicebreeder-package.json file")
    validate.add_argument("path", help="Path to devicebreeder-package.json")

    create = subparsers.add_parser("create-package", help="Create a package from a PlatformIO project")
    create.add_argument("--project-dir", required=True, help="Path to the PlatformIO project")
    create.add_argument("--env", default=None, help="PlatformIO environment name (optional; auto-detected when omitted)")
    create.add_argument("--name", required=True, help="Firmware package name")
    create.add_argument("--version", default=None, help="Optional version label")
    create.add_argument("--out", default=None, help="Output directory for the package (optional; defaults to current directory/<name>)")
    create.add_argument("--chip", default=None, help="Override chip type")
    create.add_argument("--baud-rate", type=int, default=None, help="Override baud rate")
    create.add_argument("--before", default=None, help="Override esptool before-reset mode")
    create.add_argument("--after", default=None, help="Override esptool after-reset mode")
    create.add_argument("--skip-flashed", action="store_true", help="Force skip-flashed on in the generated manifest")
    create.add_argument("--erase-all", action="store_true", help="Force erase-all on in the generated manifest")

    monitor = subparsers.add_parser("monitor", help="Open a simple serial monitor for a port")
    monitor.add_argument("--port", required=True, help="Serial port to monitor")
    monitor.add_argument("--baud", type=int, default=115200, help="Baud rate")

    return parser


def main() -> None:
    configure_logging()
    parser = build_parser()
    argv = sys.argv[1:]
    known_commands = {"serve", "scan-packages", "validate-package", "create-package", "monitor"}
    if not argv or argv[0] not in known_commands:
        argv = ["serve", *argv]
    args = parser.parse_args(argv)

    if args.command == "serve":
        uvicorn.run(
            "devicebreeder.app:create_app",
            host=args.host,
            port=args.port,
            factory=True,
            reload=args.reload,
        )
        return

    if args.command == "scan-packages":
        packages = scan_firmware_packages(args.scan_dir)
        payload = {"scan_dir": str(Path(args.scan_dir).expanduser().resolve()), "count": len(packages), "packages": [item.to_dict() for item in packages]}
        print(json.dumps(payload, indent=2))
        return

    if args.command == "validate-package":
        validation = validate_firmware_package(args.path)
        print(json.dumps(validation.to_dict(), indent=2))
        raise SystemExit(0 if validation.ok else 1)

    if args.command == "create-package":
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
        print(
            json.dumps(
                {
                    "manifest_path": str(result.manifest_path),
                    "source": result.discovery_source,
                    "package": result.package,
                },
                indent=2,
            )
        )
        return

    if args.command == "monitor":
        with serial.Serial(args.port, args.baud, timeout=0.25) as handle:
            print(f"Monitoring {args.port} at {args.baud} baud. Press Ctrl+C to stop.")
            try:
                while True:
                    raw = handle.readline()
                    if not raw:
                        continue
                    print(raw.decode("utf-8", errors="replace").rstrip("\r\n"))
            except KeyboardInterrupt:
                print("Serial monitor closed.")
        return


if __name__ == "__main__":
    main()
