# Contributing to DeviceBreeder

Start with the [operator workflow](README.md) and [factory guide](docs/factory.md). Changes to discovery, queueing, verification or retry behavior should include tests for disconnected and replacement boards.

## Build from source

Install the [platform prerequisites](README.md#1-prepare-the-workstation). Run commands from the repository root. The desktop shell and CLI share the Rust backend and embed the dashboard in `devicebreeder/static/dist/`.

```sh
cargo build --locked --release --manifest-path backend/Cargo.toml
cargo build --locked --release --manifest-path desktop/Cargo.toml
```

The outputs are `backend/target/release/devicebreeder` and `desktop/target/release/devicebreeder-desktop`, with `.exe` on Windows. A custom `CARGO_TARGET_DIR` overrides those paths. The launchers prefer prebuilt files in the root `dist/` directory. If you have a local build there, run the new executable directly to verify source changes.

## Package the desktop app

The [installer workflow](.github/workflows/installers.yml) can be run manually from GitHub Actions. It produces build artifacts for review. It does not create a release or change repository visibility. See the [workstation installation guide](docs/install.md) to try the resulting files.

| Host | Packaging command | Output in `dist/` |
| --- | --- | --- |
| Windows x64 | Install [NSIS 3](https://nsis.sourceforge.io/) and run `.\tools\build-windows.ps1` in PowerShell with Rust MSVC. | Per-user setup executable and Start menu entry |
| Debian or Ubuntu | Add `dpkg-dev` and `desktop-file-utils` to the build requirements. Run `./tools/build-linux.sh`. | A `.deb` for the host architecture with shared library dependencies |
| macOS | Run `./tools/build-macos.sh`. | `DeviceBreeder.app` and `DeviceBreeder-macOS.zip` for the current architecture |

The local Mac build is ad hoc signed and the Windows installer is unsigned. Before distributing binaries, check the platform's signing requirements, verify third-party notices, run the installer and uninstaller on a clean workstation and publish checksums alongside approved artifacts.

The original chip artwork is in [desktop/devicebreeder.svg](desktop/devicebreeder.svg). With the browser test dependencies installed, run `node frontend/icons.mjs` to regenerate the ICO, the GTK PNG and the raw 64×64 window icon. Rebuild the desktop packages after changing them.

## Dashboard changes

Use Node.js 24 and npm. The repository includes built assets so workstation operators can skip this step. After editing frontend source, rebuild the dashboard **before** compiling Rust, then include the new assets and any removed hashes in your change.

```sh
cd frontend
npm ci
npm run build
node notices.mjs
cd ..
```

`frontend/src` contains the React UI. The [Liquid Glass components](https://liquidglass.onemorethink.dev/docs/date-reel) are vendored under their [own license](frontend/src/components/liquid-glass/LICENSE). Keep the local `GlassTabs` slide option, reduced-motion support and `data-glass-static` rendering path when updating them. The static path avoids repeatedly sampling dense panels on pointer movement.

## Run the checks

```sh
cargo test --locked --manifest-path backend/Cargo.toml
cargo test --locked --manifest-path desktop/Cargo.toml
cargo build --locked --manifest-path backend/Cargo.toml
cd frontend
npx playwright install chromium
npm run test:desktop
npm run screenshots
```

Run `npm ci` in `frontend/` first if you skipped the dashboard build. Set `CHROME_PATH` to an installed Chrome executable to skip the Chromium download, or `DEVICEBREEDER_BIN` to test a specific CLI binary. Run `npm run test:desktop -- /path/to/firmware.zip /path/to/application.bin` to include your own local fixtures. Keep all customer files outside this repository.

- The Rust tests exercise the service and simulated ports, including a four-board queue, slot reuse, duplicate handling and history expiry.
- The browser test starts a local service with a disposable library. It checks imports, controls, navigation, history and settings. It never requests a device write.
- `npm run screenshots` renders the built UI with fixed demo data. It checks the batch table at several widths and replaces the four images in `docs/screenshots/`. Review the results before committing them.
- The independent [GTK client](linux-desktop/README.md) and [legacy Python code](docs/legacy-python.md) have separate build instructions. The root launchers use Rust.

For changes that affect flashing, document which hardware was tested. Before relying on a release in production, use spare ESP32 and ESP32-S3 boards to check chip identification, verification, reset, serial I/O and repeat runs. Check that an incompatible package fails before writing. Include an unplug and a board swap while another port is active.

## Report a problem

[Open an issue](https://github.com/trontechh/DeviceBreeder/issues/new/choose) with your OS, app version, board model, USB adapter, import type, number of ports, parallel limit and steps to reproduce. Include the exact error and indicate whether the problem also affects a single board. Redact MAC addresses, serial numbers, local paths, customer names and credentials. Keep proprietary firmware, keys and full production logs private.

## Licensing

DeviceBreeder uses the [MIT license](LICENSE). Preserve upstream notices when changing vendored code and regenerate [dashboard notices](docs/dashboard-notices.txt) after dependency updates.
