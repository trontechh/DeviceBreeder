#!/usr/bin/env bash
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "$0")" && pwd)
binary=${1:-"$project_dir/target/release/devicebreeder-desktop"}
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$project_dir/Cargo.toml")
architecture=$(dpkg --print-architecture)
output="$project_dir/dist/devicebreeder-desktop_${version}_${architecture}.deb"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
chmod 0755 "$stage"

install -Dm755 -- "$binary" "$stage/usr/bin/devicebreeder-desktop"
install -Dm644 -- "$project_dir/assets/com.devicebreeder.Desktop.desktop" \
    "$stage/usr/share/applications/com.devicebreeder.Desktop.desktop"
install -Dm644 -- "$project_dir/assets/icon.png" \
    "$stage/usr/share/icons/hicolor/256x256/apps/com.devicebreeder.Desktop.png"
install -Dm644 -- "$project_dir/README.md" "$stage/usr/share/doc/devicebreeder-desktop/README.md"
mkdir -p -- "$stage/DEBIAN" "$project_dir/dist"

cat > "$stage/DEBIAN/control" <<CONTROL
Package: devicebreeder-desktop
Version: $version
Architecture: $architecture
Maintainer: DeviceBreeder
Section: electronics
Priority: optional
Depends: libc6 (>= 2.39), libgcc-s1, libgtk-3-0t64, libudev1
Description: DeviceBreeder desktop flasher for ESP32 boards
 Import firmware packages, flash ESP32 and ESP32-S3 over USB, and monitor serial output.
CONTROL

desktop-file-validate "$stage/usr/share/applications/com.devicebreeder.Desktop.desktop"
dpkg-deb --root-owner-group --build "$stage" "$output"
