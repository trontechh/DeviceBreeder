# Install DeviceBreeder on a workstation

[First board](../README.md#3-verify-the-first-board) · [Factory guide](factory.md) · [Build packages](../CONTRIBUTING.md#package-the-desktop-app)

Choose your operating system on the [DeviceBreeder 1.2.0 downloads page](https://github.com/trontechh/DeviceBreeder/releases/tag/v1.2.0). With only a source ZIP or a Git checkout, follow the [source setup](../README.md#build-from-source). The installers include the dashboard and require no development environment on the workstation.

Compare the SHA-256 digest of your installer with its entry in [SHA256SUMS.txt](https://github.com/trontechh/DeviceBreeder/releases/download/v1.2.0/SHA256SUMS.txt). Use `Get-FileHash <file>` in PowerShell, `sha256sum <file>` on Linux or `shasum -a 256 <file>` on macOS. The Windows installer is unsigned. The Mac bundle is ad hoc signed and has not been notarized. Follow your organization's software approval process before installing across a fleet.

## Windows x64

1. Check that the [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) is installed. Setup checks both machine and user installations. If it is missing, install the runtime and run setup again.
2. Run `DeviceBreeder-<version>-windows-x64-setup.exe` as the operator. It installs into `%LOCALAPPDATA%\Programs\DeviceBreeder` for that account.
3. Launch **DeviceBreeder** from Start. The CLI is available at `%LOCALAPPDATA%\Programs\DeviceBreeder\devicebreeder.exe`. Use Device Manager to verify that connecting a board creates a COM port.

Close DeviceBreeder after all jobs finish before upgrading. Uninstall it in **Settings → Apps → Installed apps**. The user profile and firmware library remain in place.

## Debian and Ubuntu Linux

Run `dpkg --print-architecture`. Use `amd64` on 64-bit Intel/AMD PCs and `arm64` on 64-bit ARM systems. Choose a package compatible with your distribution's installed libraries.

Put the matching package in an otherwise empty folder. From that folder run

```sh
sudo apt install ./devicebreeder_*_$(dpkg --print-architecture).deb
devicebreeder --version
```

APT resolves GTK, WebKitGTK and USB library dependencies. If your distribution cannot satisfy them, [build locally](../CONTRIBUTING.md#package-the-desktop-app). The `.deb` package is intended for Debian-family systems.

Open **DeviceBreeder** from the application menu as your normal account. The CLI command `devicebreeder` opens a local browser service. Close the desktop app before running the service under the same profile. Check [serial permissions](factory.md#usb-access) if the board appears in the OS but the app cannot open it.

Use `sudo apt remove devicebreeder` to uninstall. The independent [legacy GTK application](../linux-desktop/README.md) has a different package and profile.

## macOS

The published ZIP requires Apple silicon and macOS 13 or later. For Intel Macs, [build from source](../README.md#build-from-source). Extract `DeviceBreeder-macOS.zip`, move `DeviceBreeder.app` into Applications and open it. For a local build on your Mac, use `./tools/build-macos.sh` from the repository root. The script builds for the current Mac and verifies the ad hoc signature.

## Before loading the first batch

Open **Devices** without connecting a target. Confirm **Connected** and **Auto-flash Off**. Select the approved firmware package, verify the intended chip and version and flash one spare unit. Follow the [factory guide](factory.md) for the full batch.
