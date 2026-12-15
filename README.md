# DeviceBreeder

**Flash ESP32 and ESP32-S3 boards in parallel from one workstation.** Select a firmware package once, verify the first board, then keep the line moving by replacing each finished board as its USB port becomes available.

**[Download v1.2.0](https://github.com/trontechh/DeviceBreeder/releases/tag/v1.2.0)** · [Install](docs/install.md) · [Build from source](#build-from-source) · [Run a batch](#run-a-batch) · [Factory guide](docs/factory.md) · [Package format](docs/firmware.md) · [Troubleshooting](#troubleshooting)

![Four USB ports on the Devices screen. Two ESP32-S3 boards are flashing and two have completed verification.](docs/screenshots/batch.png)

*The screenshots use simulated boards, firmware and history. No firmware is bundled.*

## Get started

Choose the download for your workstation. Each package includes the dashboard and runs locally. Read the [installation guide](docs/install.md) for prerequisites and [verify the first board](#3-verify-the-first-board) before starting a batch.

| Workstation | Download v1.2.0 | Start |
| --- | --- | --- |
| Windows x64 | [Setup EXE](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/DeviceBreeder-1.2.0-windows-x64-setup.exe) | Run setup, then open **DeviceBreeder** from Start. Requires WebView2. |
| Debian or Ubuntu | [x64 DEB](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/devicebreeder_1.2.0_amd64.deb) · [ARM64 DEB](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/devicebreeder_1.2.0_arm64.deb) | [Install with APT](docs/install.md#debian-and-ubuntu-linux), then open **DeviceBreeder** from the application menu. |
| macOS 13+ on Apple silicon | [Mac ZIP](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/DeviceBreeder-macOS.zip) | Extract the ZIP and move `DeviceBreeder.app` to Applications. |

The Windows installer is unsigned. The Mac app is ad hoc signed and has not been notarized. Compare your download with the [SHA-256 checksums](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/SHA256SUMS.txt). On Intel Macs, [build from source](#build-from-source).

## Build from source

Use these instructions for a Git checkout or a source ZIP. The first build downloads dependencies and can take several minutes. Subsequent runs can work offline. Node.js is only needed for dashboard development.

### 1. Prepare the workstation

Install [Git](https://git-scm.com/downloads) and [Rust with Cargo](https://rustup.rs/) (Rust 1.95 or newer). Use the current stable Rust toolchain. You also need the platform tools below.

| Platform | Build requirements |
| --- | --- |
| macOS | Install the Xcode Command Line Tools with `xcode-select --install`. The app bundle targets macOS 13 or newer. |
| Windows | Use the [MSVC toolchain](https://rust-lang.org/tools/install/) with the **Desktop development with C++** workload and Windows SDK. Install the [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) if missing. |
| Linux | Install a C build toolchain, [libudev](https://github.com/serialport/serialport-rs#dependencies), pkg-config, GTK 3 and [WebKitGTK 4.1](https://github.com/tauri-apps/wry#platform-specific-notes). |

On Ubuntu 24.04, run these commands in a terminal.

```sh
sudo apt update
sudo apt install build-essential pkg-config libudev-dev libgtk-3-dev libwebkit2gtk-4.1-dev
```

### 2. Open the app

Clone the repository once. If you downloaded the source ZIP, extract it and open a terminal in the folder containing `start_devicebreeder.sh`.

```sh
git clone https://github.com/trontechh/DeviceBreeder.git
cd DeviceBreeder
```

| Where to run | Desktop window | Local browser |
| --- | --- | --- |
| macOS or Linux terminal | `./start_devicebreeder.sh` | `./start_devicebreeder.sh --server` |
| Windows PowerShell | `.\start_devicebreeder.bat` | `.\start_devicebreeder.bat --server` |

Choose one mode per workstation profile. Both commands run from the repository root. In browser mode, open [127.0.0.1:8787](http://127.0.0.1:8787/) and leave the terminal running. Both modes use the same local firmware library. **Connected** means the dashboard can reach the local service. The **Connected devices** count tells you how many boards it sees.

### 3. Verify the first board

1. Leave **Auto-flash** off. Under **Devices**, click **Choose firmware file**. Select a trusted ZIP for the board. Importing validates and selects the package without writing to a board.
2. Check **Active firmware** for the intended name, version and chip. Open **Firmware** to review the addresses. A full chip erase removes existing data.
3. Connect one board with a USB data cable. Match its port to the row in **Devices** and click **Flash**. Keep it connected through verification.
4. Wait for **completed**. Check the new firmware starts and performs the expected function. Use **Serial → Open Monitor** if the application prints a startup message. Close the monitor before starting the batch.

> [!IMPORTANT]
> For blank boards, use a complete package with the images and offsets from your build. A standalone BIN is only for an existing compatible installation with its application at `0x10000`. DeviceBreeder cannot infer the partition layout of a board from an application BIN.

## Run a batch

| Production task | What to do |
| --- | --- |
| Start a tray of boards together | Set **Settings → Parallel flashes**, save, then click **Devices → Flash all ready**. Additional eligible boards wait for a free slot. |
| Replace boards continuously | Disconnect unrelated devices. Enable **Auto-flash** in **Settings** and save. Already connected ready boards can start immediately. Replace each finished board after its port disconnects. |
| Investigate an exception | Select the port to read its log. Correct the issue, then use **Flash** for one board or **Retry failed** for the failed group. |
| End a run | Stop loading new boards. Wait for queued and active work to finish. Turn off **Auto-flash**, save and review **History**. |

The default is four parallel flashes. The best setting depends on your boards, image size, cables and hub. The [factory guide](docs/factory.md) covers station setup, duplicate detection, batch changes and measuring verified boards per hour.

### Firmware and traceability

| [Firmware library](docs/screenshots/firmware.png) | [Flash history](docs/screenshots/history.png) |
| --- | --- |
| [![Firmware library showing two validated packages and the selected image offsets.](docs/screenshots/firmware.png)](docs/screenshots/firmware.png) | [![Flash history showing sample MAC addresses, versions, ports and durations with a date filter.](docs/screenshots/history.png)](docs/screenshots/history.png) |
| Import a ZIP, BIN or folder. Inspect the chip and flash addresses before selecting a build. | Search by MAC, version, package, port or chip. Attempts expire after **24 hours**. |

The [firmware guide](docs/firmware.md) covers package creation, PlatformIO builds, CLI commands, local storage and recovering deleted files.

## Troubleshooting

| Symptom | First check |
| --- | --- |
| `cargo` is missing | Reopen the terminal after installing Rust. Run `rustc --version` and `cargo --version`. |
| No board appears | Check **Scan for devices**, try a known data cable, confirm the OS sees the USB serial port, then click **Refresh USB**. [See the waiting screen](docs/screenshots/dashboard.png). |
| Port busy or permission denied | Close other serial tools. On Linux, check the device node's group and your current group membership. See [USB access](docs/factory.md#usb-access). |
| **Flash all ready** is disabled | Select firmware with an explicit target chip. Close the serial monitor, turn off **Manual bootloader** and check for a supported ready port. |
| Bootloader connection fails | With auto-flash off, hold **BOOT**, tap **EN/RESET**, release **BOOT**, enable **Manual bootloader** and flash the individual board. |
| A second window cannot start | Close the other service using the same profile after its work finishes. For a busy browser port, pass `--server --port 0` and open the printed address. |

## Development and license

See [Contributing](CONTRIBUTING.md) for builds, tests, screenshots and bug reports. The [standalone GTK edition](linux-desktop/README.md) and [previous Python implementation](docs/legacy-python.md) are separate from the desktop app described here.

DeviceBreeder is released under the [MIT license](LICENSE). The [Liquid Glass components](frontend/src/components/liquid-glass/LICENSE) and [bundled dashboard dependencies](docs/dashboard-notices.txt) retain their own licenses.
