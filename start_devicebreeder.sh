#!/usr/bin/env sh
set -eu
cd "$(dirname "$0")"

require_cargo() {
    if ! command -v cargo >/dev/null 2>&1; then
        echo "Building DeviceBreeder requires Rust 1.95+ and Cargo. See README.md or https://rustup.rs/." >&2
        exit 1
    fi
}

# With no arguments, open the native app. Otherwise forward a CLI command.
if [ "$#" -gt 0 ]; then
    if [ "$1" = "--server" ]; then shift; set -- serve "$@"; fi
    if [ -x dist/devicebreeder ]; then exec ./dist/devicebreeder "$@"; fi
    require_cargo
    exec cargo run --locked --release --manifest-path backend/Cargo.toml -- "$@"
fi
if [ "$(uname -s)" = Darwin ] && [ -x dist/DeviceBreeder.app/Contents/MacOS/DeviceBreeder ]; then
    exec open dist/DeviceBreeder.app
fi
if [ -x dist/devicebreeder-desktop ]; then exec ./dist/devicebreeder-desktop; fi
require_cargo
exec cargo run --locked --release --manifest-path desktop/Cargo.toml
