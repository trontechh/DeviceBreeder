#!/usr/bin/env sh
# Local, ad hoc signature. Distribution outside your Mac requires signing and notarization.
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { echo "Build this bundle on macOS." >&2; exit 1; }
cargo build --release --locked --manifest-path desktop/Cargo.toml
root="${CARGO_TARGET_DIR:-desktop/target}"
app="dist/DeviceBreeder.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$root/release/devicebreeder-desktop" "$app/Contents/MacOS/DeviceBreeder"
install -m 644 desktop/Info.plist "$app/Contents/Info.plist"
install -m 644 LICENSE "$app/Contents/Resources/DeviceBreeder-LICENSE.txt"
install -m 644 docs/dashboard-notices.txt "$app/Contents/Resources/Dashboard-NOTICES.txt"
install -m 644 frontend/src/components/liquid-glass/LICENSE "$app/Contents/Resources/Liquid-Glass-LICENSE.txt"
sips -s format icns favicon.ico --out "$app/Contents/Resources/DeviceBreeder.icns" >/dev/null
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --keepParent "$app" dist/DeviceBreeder-macOS.zip
echo "Built $app and dist/DeviceBreeder-macOS.zip"
