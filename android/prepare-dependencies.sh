#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
mkdir -p .deps/licenses
scratch=$(mktemp -d .deps/download.XXXXXXXX)
trap 'rm -rf -- "$scratch"' EXIT

fetch_source() {
    local repo=$1 version=$2 checksum=$3
    local folder="${repo##*/}-${version}"
    if [[ ! -d ".deps/$folder" ]]; then
        curl --fail --silent --show-error --location --retry 2 \
            "https://codeload.github.com/$repo/tar.gz/refs/tags/v$version" \
            --output "$scratch/source.tar.gz"
        printf '%s  %s\n' "$checksum" "$scratch/source.tar.gz" | sha256sum --check
        tar -xzf "$scratch/source.tar.gz" -C "$scratch"
        mv -- "$scratch/$folder" ".deps/$folder"
    fi
    local license=".deps/$folder/LICENSE"
    [[ -f "$license" ]] || license="$license.txt"
    cp -- "$license" ".deps/licenses/$folder-LICENSE.txt"
}

fetch_source espressif/esp-serial-flasher 2.1.0 1f59230682414e9cad1384f037fed3a8b946606dada4b5e2c8ced6bb40da93cf
fetch_source mik3y/usb-serial-for-android 3.10.0 7831d3791eeb7e83a59e8ba7ba90725d578a2a0476b98ee25d639f695d788da5
