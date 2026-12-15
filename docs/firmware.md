# Firmware packages and local files

[DeviceBreeder](../README.md) · [Factory guide](factory.md) · [Build and test](../CONTRIBUTING.md)

## Choose the right input

| You have | Use | What happens |
| --- | --- | --- |
| A release ZIP | **Devices → Choose firmware file** | The app validates the package, copies the manifest and referenced images into the library, then selects it. |
| One application BIN | **Choose firmware file** | The app checks the ESP image, chip, application descriptor, checksum and optional digest, then prepares an application-only update at `0x10000`. |
| An unpacked package | **Firmware → Import folder** | The app copies the package with its relative image paths. |
| An existing library | **Firmware → Scan Packages** | The chosen folder becomes the active library. Files are indexed in place. |

Importing alone never starts a write. If validation fails, the previous selection stays active. Check **Active firmware** after every import. Identical imports reuse a saved copy. Different versions and changed binaries are kept separately.

![The Firmware screen shows the selected target, image addresses and a PlatformIO package form.](screenshots/firmware.png)

For a blank board, a different partition table, a merged image or an application at another offset, use a manifest package. A standalone BIN leaves the existing bootloader, partitions and OTA selection unchanged. Use it only when the existing board layout and boot selection match your application.

## Build a ZIP

Include exactly one file named `devicebreeder-package.json` with its images. You can put the files at the ZIP root or in a containing folder. The importer accepts up to 4,096 entries and 256 MiB for both the ZIP and its expanded contents. Avoid symlinks, encrypted entries, duplicate paths and references outside the package.

```text
weather-2.4.1/
├── devicebreeder-package.json
├── bootloader.bin
├── partitions.bin
└── firmware.bin
```

The example below illustrates one ESP32-S3 build. Use the exact addresses and **every required image** from your own build recipe. Some builds include extra images such as OTA boot data. A package marked valid can still target the wrong product or flash layout.

```json
{
  "name": "Weather Station",
  "version": "2.4.1",
  "chip": "esp32s3",
  "baud_rate": 460800,
  "before": "default-reset",
  "after": "hard-reset",
  "erase_all": false,
  "parts": [
    { "address": "0x00000000", "file": "bootloader.bin" },
    { "address": "0x00008000", "file": "partitions.bin" },
    { "address": "0x00010000", "file": "firmware.bin" }
  ]
}
```

Use `esp32` or `esp32s3` for the explicit chip needed by batch and automatic flashing. Keep image paths relative to the manifest directory. Missing images, unsafe paths, overlapping erase sectors and unsupported command options are rejected. Keep `erase_all` false unless the build explicitly requires erasing the entire chip and you can lose the existing contents.

## Package an existing build

Build the PlatformIO environment first. In **Firmware → Create From PlatformIO**, enter the project directory, environment, name and version. Check the target chip and click **Create PlatformIO Package**. The generator reads build artifacts under `.pio/build` and supported recipes. It does not run project scripts. The default destination is the current library.

For a saved esptool write-flash recipe, use `package-from-command`. DeviceBreeder parses the recipe as data. Relative paths are resolved from the recipe file's directory, or from the working directory for an inline `--command`.

## CLI reference

Run these commands from the repository root. Replace paths, names, environment and port with your values. In PowerShell use `.\start_devicebreeder.bat` in place of `./start_devicebreeder.sh`. You can also [build the CLI](../CONTRIBUTING.md#build-from-source) and use the executable directly.

```sh
./start_devicebreeder.sh --help
./start_devicebreeder.sh scan-packages --dir ./library
./start_devicebreeder.sh validate-package ./weather-2.4.1/devicebreeder-package.json
./start_devicebreeder.sh create-package --project-dir ./weather --env s3 --name weather --version 2.4.1 --out ./library/weather
./start_devicebreeder.sh package-from-command --command-file ./build/recipe.txt --name weather --out ./library/recipe
./start_devicebreeder.sh monitor --port /dev/ttyUSB0 --baud 115200
./start_devicebreeder.sh --server --port 0
```

The monitor runs until interrupted. Close it before using the same port in the dashboard. The server prints its local address. Use Ctrl+C to stop it after all jobs finish. The service binds to loopback. Keep it local to the workstation.

## Storage and recovery

| Platform | Default profile |
| --- | --- |
| macOS | `~/Library/Application Support/DeviceBreeder` |
| Windows | `%APPDATA%\DeviceBreeder` |
| Linux | `$XDG_CONFIG_HOME/devicebreeder` or `~/.config/devicebreeder` |

A new profile stores packages under `firmware/`. The configured folder and preferences are in `settings.json`. A profile lock prevents two services from controlling the same profile. Set `DEVICEBREEDER_CONFIG_DIR` before launch for a separate profile. Run only one watcher against the same physical boards.

Flash attempts in `history.json` expire after 24 hours. The service prunes expired records at startup, on history reads and periodically while running. Firmware packages stay on disk until removed.

**Delete Firmware** moves the manifest and its unshared local images into `.devicebreeder-trash/<id>/` under the package folder. This also applies to libraries scanned in place. Deletion is blocked while jobs are queued or active. The app excludes recovery folders from future scans and displays the recovery path. To recover, move archived files back to their original relative paths without overwriting newer files, then scan the library again. If a manifest is invalid, some images may remain in place.

## Local API

The dashboard uses same-origin HTTP and WebSocket requests. `POST /api/packages/import` accepts multipart `files` and returns the selected package and a `created` flag. `POST /api/packages/delete` accepts a JSON object with a `path` pointing to a manifest in the active library and returns the `recovery_path`. See the [Rust routes](../backend/src/api.rs) for details.
