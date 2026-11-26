#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo 'Usage: bash scripts/package-source.sh OUTPUT_DIR' >&2
    exit 2
fi

mkdir -p "$1"
output=$(realpath "$1")
root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
source="$work/openfax-source"
mkdir -p "$source"

# Use the exact release commit. Local profiles, reports and generated binaries
# are outside this tree.
git -C "$root" archive HEAD | tar -xf - -C "$source"
(
    cd "$source"
    mkdir -p .cargo target/native
    cargo vendor --locked --offline --versioned-dirs --sync desktop/Cargo.toml vendor > .cargo/config.toml
    python3 scripts/third-party-notices.py vendor THIRD-PARTY-NOTICES
    cp -R third-party THIRD-PARTY-NOTICES/upstream
    export CARGO_HOME="$work/cargo-check"
    cargo metadata --locked --offline --format-version 1 > /dev/null
    cargo metadata --locked --offline --format-version 1 --manifest-path desktop/Cargo.toml > /dev/null
)

# Reuse the checked native inputs and original notices staged by the Linux job.
tar -xzf "$output/openfax-native-sources.tar.gz" -C "$source/target/native" \
    spandsp_0.0.6+dfsg.orig.tar.xz tiff-4.7.2.tar.xz
tar -xzf "$output/openfax-native-sources.tar.gz" -C "$source/THIRD-PARTY-NOTICES" \
    Octicons-LICENSE SpanDSP-COPYING LibTIFF-LICENSE.md

tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - -C "$source" \
    THIRD-PARTY-NOTICES | gzip -n > "$output/openfax-notices.tar.gz"
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - -C "$work" \
    openfax-source | gzip -n > "$output/openfax-source.tar.gz"
