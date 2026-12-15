# Legacy Python reference

This is the previous console documentation. The supported desktop launchers and the current dashboard use the Rust service. The old Python API lacks Rust-only features such as flash history. The launcher examples and file paths below describe the previous release.

## What changed in `0.2.0`

- Package discovery now scans a local directory for `devicebreeder-package.json` files
- The UI shows package cards instead of requiring a raw manifest path every time
- Package validation is surfaced in the UI and CLI
- PlatformIO package generation is more robust and can derive flash parts from recipe files, `idedata.json`, PlatformIO envdump, or build-artifact fallback
- ESP32-S3 fallback packaging now supports:
  - `0x00000000 -> bootloader.bin`
  - `0x00008000 -> partitions.bin`
  - `0x0000e000 -> boot_app0.bin`
  - `0x00010000 -> firmware.bin`
- Live serial monitor support was added with per-device buffers and port-collision handling
- Device controls now include retry, refresh USB scan, clear completed, remove disconnected, clear all devices, and stop active jobs
- The top bar supports custom workstation logos with a safe placeholder fallback
- CLI subcommands were added for serving, scanning, package creation, validation, and simple serial monitoring

## Requirements

- Python `3.10+`
- `esptool`
- `pyserial`
- `python-multipart`
- `fastapi`
- `uvicorn`

Install the project in your environment:

```bash
python -m pip install -e ".[test]"
```

## Run the server

The default command still runs the server:

```bash
devicebreeder
```

You can also use the explicit subcommand:

```bash
devicebreeder serve --host 127.0.0.1 --port 8787
```

Use the Python entry point in a dedicated virtual environment. The root launchers now start the Rust edition. Close the Rust app first. Both editions can use the same profile directory.

Then open:

```text
http://127.0.0.1:8787
```

No separate frontend dev server is required for normal usage.

## Frontend build (only when editing UI)

The UI source lives in `frontend/` and is built into `devicebreeder/static/dist/`.

```bash
cd frontend
npm install
npm run build
```

After build, launch with `devicebreeder` as usual.

## UI layout

The browser UI is organized into four main sections:

- `Header`
  - DeviceBreeder branding
  - automatic logo loading
  - selected package summary
  - watcher/server health badges
- `Firmware Package`
  - package scan directory
  - package list and validation state
  - selected package detail
  - PlatformIO package creation form
- `Connected Devices`
  - real-time device table
  - flash/retry/clear actions
  - selected device detail and per-device flash log
- `Serial Monitor`
  - per-device serial output
  - baud selection
  - open/close/clear controls
  - auto-scroll
- `Activity Log`
  - structured runtime events for scans, validation, flashing, monitoring, and errors

## Package discovery

DeviceBreeder now scans a local directory recursively for packages.

A package is any folder that contains:

- `devicebreeder-package.json`
- one or more referenced binary files

The default scan directory is the current working directory the server started from. You can change it in the UI by editing the package scan directory and clicking `Scan Packages`.

The backend remembers the last scan directory and the last selected package in:

- `%APPDATA%\DeviceBreeder\settings.json` on Windows
- `~/Library/Application Support/DeviceBreeder/settings.json` on macOS
- `$XDG_CONFIG_HOME/devicebreeder/settings.json` or `~/.config/devicebreeder/settings.json` on Linux

## Package format

The current manifest format is:

```json
{
  "name": "warehouse-s3",
  "version": "2026.04.14",
  "chip": "esp32s3",
  "baud_rate": 921600,
  "before": "default-reset",
  "after": "hard-reset",
  "skip_flashed": false,
  "erase_all": false,
  "extra_esptool_args": [],
  "parts": [
    { "address": "0x00000000", "file": "bootloader.bin" },
    { "address": "0x00008000", "file": "partitions.bin" },
    { "address": "0x0000e000", "file": "boot_app0.bin" },
    { "address": "0x00010000", "file": "firmware.bin" }
  ]
}
```

### Validation rules

When a package is scanned or selected, DeviceBreeder validates:

- manifest JSON structure
- required address/file data
- existence of each referenced file
- detected image chip and declared target, baud rate, nonempty files, flash capacity and shared erase sectors
- strict JSON booleans for `erase_all` and `skip_flashed` and their aliases. Quoted values such as `"false"` are invalid
- flash part list shown in the UI

It also keeps best-effort backward compatibility for older manifests that use legacy keys such as `flash_files`, `images`, or `segments`.

## Creating packages from PlatformIO

The backend helper can build a package directly from:

- a PlatformIO project directory
- a selected environment name
- package name
- version
- output folder

### Discovery strategy

Package generation tries these sources in order:

1. known recipe files in `.pio/build/<env>/`
   - `flasher_args.json`
   - `flash_args`
   - `flash_project_args`
   - `upload_args`
2. `.pio/build/<env>/idedata.json`
3. PlatformIO `envdump` if `pio` or `platformio` is installed
4. build-artifact fallback

The fallback is especially important for local Windows setups where PlatformIO CLI may not be on `PATH` even though the project has already been built.

### ESP32-S3 support

For ESP32-S3 environments, the fallback packaging path supports the layout you requested when applicable:

- `0x00000000 -> bootloader.bin`
- `0x00008000 -> partitions.bin`
- `0x0000e000 -> boot_app0.bin`
- `0x00010000 -> firmware.bin`

If `boot_app0.bin` is needed and not in the build directory, DeviceBreeder also searches common PlatformIO package locations such as `~/.platformio/packages/**/boot_app0.bin`.

### CLI example

```bash
devicebreeder create-package \
  --project-dir C:\projects\warehouse-fw \
  --name warehouse-s3
```

`--env` is optional and is auto-detected when omitted.

`--out` is optional and defaults to `<current working directory>/<package-name>`.

### UI flow

In the `Firmware Package` panel:

1. fill in project directory
2. optionally enter the PlatformIO environment
3. enter package name and optional version
4. optionally choose an output folder
5. click `Create PlatformIO Package`

The UI defaults to `<current library>/<package-name>`. When the output already contains a different build, DeviceBreeder writes a separate folder with a fingerprint suffix. Each build is validated before publication.

If a copied PlatformIO project still points at the original machine, DeviceBreeder resolves build files from the selected local environment. When the recipe names `boot_app0.bin`, supply the matching file in the build folder or install the matching PlatformIO framework. An incomplete recipe cannot be published.

After creation, the UI rescans packages and selects the new package automatically.

## Flashing behavior

Auto-flash starts off on server launch, package selection, import and **Clear All Devices**. Enable it in Runtime Settings for the current session and package. **Flash All Ready** skips completed, failed, monitored and busy devices. Use **Retry Failed** for failures or **Flash again** for a deliberate repeat.

Each queued job retains the selected package, port and settings. Selection, deletion and imports are blocked during pending work. The worker checks a private copy against the selected fingerprint before using it. A changed binary aborts the job. The session remembers the latest successful firmware by attachment and detected MAC across dashboard cleanup. Duplicate USB serial numbers on different ports are tracked separately.

The flashing pipeline follows these steps.

1. watches USB serial ports continuously
2. detects connected devices
3. probes the device with `esptool read-mac`
4. extracts chip and MAC when possible
5. validates package files before flashing
6. warns clearly and aborts on chip mismatch when package and detected chip do not match
7. closes the serial monitor on that port before flashing
8. flashes using the exact address/file pairs from the selected package
9. updates progress and status live
10. marks success or failure in real time

### Device states

Main device states now include:

- `detected`
- `probing`
- `ready`
- `queued`
- `flashing`
- `verifying`
- `completed`
- `failed`
- `disconnected`
- `monitoring`

## Serial monitor behavior

The serial monitor is live in the browser UI and backed by the same websocket event stream as the flashing dashboard.

Key behaviors:

- select a monitor target device/port from the Serial Monitor panel and open the monitor
- choose the baud rate, default `115200`
- clear the monitor buffer without losing device state
- auto-scroll can be toggled in the UI
- recent monitor output is preserved per device
- open/close transitions appear in the UI and activity log

### Port collision protection

Flashing and serial monitoring do not share the same serial port at the same time.

When a flash starts:

- the monitor for that port is closed automatically first
- the device row and activity log show that transition
- once flashing is finished, the port can be reopened from the UI
- optional monitor reopen after flash is supported by backend settings

## Device management controls

The device panel includes:

- `Flash All Ready`
- `Retry Failed`
- `Refresh USB Scan`
- `Clear Completed`
- `Remove Disconnected`
- `Clear All Devices`
- `Start Watcher`
- `Stop Watcher`

Per-device controls include:

- flash selected device
- open or close monitor
- stop active flashing job
- clear the device flash log

### Clear all devices

`Clear All Devices` safely clears the UI/state store and cancels queued or active jobs first. If boards are still physically connected, they can reappear on the next scan, which is expected.

## CLI commands

### Run the server

```bash
devicebreeder serve --host 127.0.0.1 --port 8787
```

### Scan packages

```bash
devicebreeder scan-packages --dir C:\firmware\packages
```

### Validate a package

```bash
devicebreeder validate-package C:\firmware\packages\warehouse-s3\devicebreeder-package.json
```

### Create a package from PlatformIO

```bash
devicebreeder create-package \
  --project-dir C:\projects\warehouse-fw \
  --name warehouse-s3
```

### Simple serial monitor

```bash
devicebreeder monitor --port COM9 --baud 115200
# Linux/macOS example:
# devicebreeder monitor --port /dev/ttyUSB0 --baud 115200
```

## Logo placement and branding

By default the app uses the DeviceBreeder icon. To use your own artwork, set `logo_path` or `favicon_path` explicitly in the settings file. The app does not search the current folder for company logos.

## Logging

Structured logs are emitted in JSON-like lines through Python logging for events such as:

- package scans
- package creation
- serial monitor open and close
- serial monitor errors

The UI activity log also streams runtime events for:

- package scan
- package validation
- package selection
- device connect and disconnect
- flash start, end, cancel, and mismatch warnings
- serial monitor transitions

## Development and verification

Compile the Python modules:

```bash
python -m compileall devicebreeder tools tests
```

Run the built-in test suite:

```bash
python -m unittest discover -s tests -v
```

## Project structure

```text
DeviceBreeder/
|-- devicebreeder/
|   |-- app.py
|   |-- config.py
|   |-- coordinator.py
|   |-- firmware.py
|   |-- logging_utils.py
|   |-- models.py
|   |-- platformio_package.py
|   |-- serial_monitor.py
|   |-- state.py
|   `-- static/
|       |-- app.css (legacy fallback)
|       |-- app.js (legacy fallback)
|       |-- index.html (legacy fallback)
|       `-- dist/ (built React app served by FastAPI)
|           |-- index.html
|           `-- assets/
|               |-- *.css
|               `-- *.js
|-- frontend/
|   |-- src/
|   `-- package.json
|-- tests/
|   `-- test_firmware_parser.py
|-- tools/
|   |-- package_from_esptool_command.py
|   `-- package_platformio_project.py
|-- examples/
|   `-- devicebreeder-package.json
|-- pyproject.toml
`-- README.md
```
