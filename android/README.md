# DeviceBreeder OTG

Use an Android 8.0+ phone with USB host support and an OTG data cable. The app starts with an empty firmware library and works offline.

1. On **Flash**, tap the **Firmware** card. Use **Add firmware** below the saved list if the library already has packages. Choose **ZIP file** or **Folder**. A ZIP can contain `devicebreeder-package.json` at its root or inside a package folder. The app saves its own copy of the package.
2. Tap a package in the list to select it for automatic and manual flashing. Press and hold a package and confirm to remove its private copy. Removing the selected package clears the selection and turns off Auto-flash. Your selection persists across restarts.
3. Turn on **Auto-flash** and connect a board, or tap **Flash once** with the board connected. Approve Android's USB permission prompt if shown. Keep the app open for successive boards.
4. The app sends the bootloader reset over the ESP32-S3 native USB Serial/JTAG port. If the initial connection fails, the app can reopen the port once before identifying the chip. If Android re-enumerates the board, grant USB access again if prompted. Packages with `before: "no-reset"` require the board to be in the bootloader already. If the board still needs manual entry, hold BOOT, tap EN/RESET, release BOOT, then tap **Retry**. Some boards also need an EN/RESET tap after verification to run the firmware.
5. On **Serial Monitor**, select a baud rate and tap **Connect**. **Send** appends a line feed. ESP32-S3 native USB output requires firmware configured to use that console.
6. **Device history** shows the latest 50 completed or failed attempts. Failed attempts never block the selected firmware. Tap **Retry** or reconnect the board for Auto-flash. If USB disconnects during writing, reconnect and tap **Retry**. Both **Auto-flash** and **Flash once** skip a MAC with a completed flash in the logs. To program a completed board again, confirm **Clear logs**, then tap **Flash once** or turn **Auto-flash** back on.

The app supports USB-to-UART bridges from CP210x, CH340/CH341, and FTDI, and ESP32-S3 native USB Serial/JTAG. It uses port 0 on multiport adapters. It writes normal unencrypted flash images using manifest addresses. Packages with full-chip erase, skip-flashed, forced or encrypted writes, or image-header overrides require desktop tools. The package's flash size, when supplied, is checked against the actual board. The app reports **Verified** after the board returns a matching MD5 for every written region. That result verifies the transfer.

The app writes the partition table and OTA boot metadata included in the package. For firmware-managed OTA, use a partition table with two OTA application slots and an OTA data partition, plus firmware that implements OTA.

## Build

Install JDK 17, Android SDK Platform 36, Build Tools 35.0.0, NDK 27.0.12077973, and CMake 3.22.1. Set `JAVA_HOME` and `ANDROID_HOME`, then run from this directory.

```sh
./prepare-dependencies.sh
./gradlew assembleRelease testDebugUnitTest lintDebug
```

Sign `app/build/outputs/apk/release/app-release-unsigned.apk` with Android SDK `apksigner` and the same private key as previous builds if users are updating an existing installation. The local signing key for this build is kept outside the repository.
