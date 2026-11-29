#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 || ! "$1" =~ ^(linux|windows)$ ]]; then
    echo 'Usage: bash scripts/stage-release.sh linux|windows OUTPUT_DIR [SHARED_RELEASE_DIR]' >&2
    exit 2
fi

platform=$1
output=$2
mkdir -p "$output"

if [[ "$platform" == windows ]]; then
    core=${3:-target/x86_64-pc-windows-gnu/release}
    desktop=${3:-desktop/target/x86_64-pc-windows-gnu/release}
    cp "$desktop/OpenFax-Desktop.exe" "$core/OpenFax.exe" "$output/"
    exit
fi

core=${3:-target/release}
desktop=${3:-desktop/target/release}
cp "$desktop/OpenFax-Desktop" "$core/OpenFax" "$output/"

native=target/release-native-sources
spandsp=spandsp_0.0.6+dfsg.orig.tar.xz
tiff=tiff-4.7.2.tar.xz
mkdir -p "$native"
cp "target/native/$spandsp" "target/native/$tiff" \
    LICENSE docs/build-spandsp.md desktop/assets/Octicons-LICENSE "$native/"
tar -xJOf "target/native/$spandsp" spandsp-0.0.6+dfsg/COPYING > "$native/SpanDSP-COPYING"
tar -xJOf "target/native/$tiff" tiff-4.7.2/LICENSE.md > "$native/LibTIFF-LICENSE.md"
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - -C "$native" \
    LICENSE LibTIFF-LICENSE.md Octicons-LICENSE SpanDSP-COPYING build-spandsp.md \
    "$spandsp" "$tiff" | gzip -n > "$output/openfax-native-sources.tar.gz"
