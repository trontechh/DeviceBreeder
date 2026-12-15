#!/usr/bin/env bash
# Build the current WebKit desktop and CLI, or package a directory containing both.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C
if [[ $# == 0 ]]; then
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
  cargo build --locked --release --manifest-path desktop/Cargo.toml
  cargo build --locked --release --manifest-path backend/Cargo.toml
  binaries="$CARGO_TARGET_DIR/release"
elif [[ $# == 2 && "$1" == --from-dir ]]; then
  binaries=$2
else
  echo "Usage: $0 [--from-dir RELEASE_DIRECTORY]" >&2
  exit 2
fi
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' desktop/Cargo.toml)
[[ -n $version ]]
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
root="$work/package"
mkdir -p "$root/DEBIAN" "$work/debian" dist
desktop=/usr/lib/devicebreeder/devicebreeder-desktop
cli=/usr/bin/devicebreeder
install -Dm755 "$binaries/devicebreeder-desktop" "$root$desktop"
install -Dm755 "$binaries/devicebreeder" "$root$cli"
machine() { readelf -h "$1" | awk -F: '/Machine:/{sub(/^[ ]+/, "", $2);print $2}'; }
[[ $(machine "$root$cli") == "$(machine "$root$desktop")" ]]
case "$(machine "$root$desktop")" in
  *X86-64*) arch=amd64 ;;
  AArch64) arch=arm64 ;;
  *) echo 'Expected Linux x64 or ARM64 executables.' >&2; exit 1 ;;
esac
app=io.github.trontechh.DeviceBreeder
install -Dm644 tools/devicebreeder.desktop "$root/usr/share/applications/$app.desktop"
desktop-file-validate "$root/usr/share/applications/$app.desktop"
install -Dm644 linux-desktop/assets/icon.png "$root/usr/share/icons/hicolor/256x256/apps/$app.png"
doc="$root/usr/share/doc/devicebreeder"
install -Dm644 LICENSE "$doc/copyright"
install -Dm644 frontend/src/components/liquid-glass/LICENSE "$doc/Liquid-Glass-LICENSE.txt"
install -Dm644 docs/dashboard-notices.txt "$doc/dashboard-notices.txt"
install -Dm644 docs/factory.md "$doc/factory.md"

# Ask the build distribution which packages actually provide the linked libraries.
cat > "$work/debian/control" <<'CONTROL'
Source: devicebreeder
Section: electronics
Priority: optional
Maintainer: DeviceBreeder contributors <noreply@github.com>

Package: devicebreeder
Architecture: any
Description: DeviceBreeder USB firmware console
CONTROL
depends=$(cd "$work" && DEB_HOST_ARCH="$arch" dpkg-shlibdeps -O "$root$desktop" "$root$cli" |
  sed -n 's/^shlibs:Depends=//p')
[[ -n $depends ]]
cat > "$root/DEBIAN/control" <<CONTROL
Package: devicebreeder
Version: $version
Architecture: $arch
Maintainer: DeviceBreeder contributors <noreply@github.com>
Section: electronics
Priority: optional
Homepage: https://github.com/trontechh/DeviceBreeder
Depends: $depends
Description: DeviceBreeder USB firmware console
 Flash ESP32 and ESP32-S3 boards in parallel, monitor serial output
 and review recent programming attempts from a local dashboard.
CONTROL
out="dist/devicebreeder_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$root" "$out"
dpkg-deb --info "$out"
