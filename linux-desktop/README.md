# DeviceBreeder for Linux

Open **DeviceBreeder** from your application menu. The desktop app runs as your user and stores imported firmware and flash history under `$XDG_DATA_HOME/devicebreeder-desktop` (normally `~/.local/share/devicebreeder-desktop`).

1. Click the **Firmware** card. Use **Add firmware** below the saved list if the library already has packages. Choose **ZIP file** or **Folder**. A ZIP can contain `devicebreeder-package.json` at its root or inside a package folder. A successful import saves a private copy and selects it immediately. Auto-flash stays off until you enable it.
2. Click a saved package to select it. Right-click a package to remove its saved copy. Removing the selected package also turns off Auto-flash.
3. Connect an ESP32 or ESP32-S3 with a USB data cable. Use **Flash once**, or turn on **Auto-flash** to program supported USB bridges one board at a time while the Flash tab is open. Auto-flash pauses when several USB serial ports are connected.
4. If bootloader entry fails, hold **BOOT**, tap **EN/RESET**, release **BOOT**, enable **Manual bootloader**, then click **Retry**.
5. **Device history** shows completed and failed attempts, including the chip and base MAC when available. Failed attempts stay visible and allow **Retry** with the selected firmware. A board with a completed flash for its MAC is skipped by both **Auto-flash** and **Flash once**. To program it again, confirm **Clear logs**, then click **Flash once** or turn **Auto-flash** back on. **Serial Monitor** lets you select a port and baud rate, read output, and send lines.

USB-to-UART flashing starts at 115200 baud and switches to the package’s `baud_rate` or `baud` for uploads. If neither is set, the default is 921600, matching the web app. For adapters that struggle at this speed, set a lower rate such as 460800 in the manifest and reimport. Native USB Serial/JTAG and the serial monitor are unaffected.

The flasher uses the package's original addresses and verifies written images with the board's MD5 response. A package can include a partition table and OTA boot metadata. OTA itself is handled by the installed firmware. The app includes no firmware packages.

## Permissions

On Pop!_OS and Ubuntu, USB serial nodes normally belong to `dialout`. Check your active session with `id` and the device node with `ls -l /dev/ttyUSB* /dev/ttyACM*`. If the device requires membership in `dialout` and your account lacks it, an administrator can run `sudo usermod -aG dialout "$USER"`; sign out and back in afterward.

## Build

Install Rust 1.95+, the GTK 3 and libudev development headers, and `pkg-config`. On Debian-family systems, use `libgtk-3-dev libudev-dev pkg-config`. Run:

```sh
cargo build --locked --release
./package-deb.sh
```

The package in `dist/` targets Pop!_OS and Ubuntu 24.04. Its launcher opens the native Rust/GTK app directly.
