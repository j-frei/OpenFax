#!/usr/bin/env bash
# Build the pinned SpanDSP C ABI and its libtiff dependency as static archives.
set -euo pipefail

fetch_only=0
if [[ "${1:-}" == --fetch-only ]]; then
    fetch_only=1
    shift
fi
if [[ $# -lt 1 || $# -gt 2 ]]; then
    printf 'Usage: %s [--fetch-only] BUILD_DIR [x86_64-w64-mingw32]\n' "$0" >&2
    exit 2
fi

mkdir -p "$1"
build_root="$(cd "$1" && pwd)"
host="${2:-}"
source_cache="${OPENFAX_NATIVE_SOURCE_DIR:-$build_root}"
source_cache="$(cd "$source_cache" && pwd)"
spandsp_archive="$source_cache/spandsp_0.0.6+dfsg.orig.tar.xz"
tiff_archive="$source_cache/tiff-4.7.2.tar.xz"

verified_archive() {
    local archive="$1" url="$2" sha256="$3"
    if [[ ! -f "$archive" ]]; then
        if [[ "${OPENFAX_NATIVE_OFFLINE:-0}" == 1 ]]; then
            printf 'Missing native source archive: %s\n' "$archive" >&2
            exit 1
        fi
        curl --fail --location --retry 2 --output "$archive.part" "$url" >&2
        printf '%s  %s\n' "$sha256" "$archive.part" | sha256sum --check >&2
        mv "$archive.part" "$archive"
    fi
    printf '%s  %s\n' "$sha256" "$archive" | sha256sum --check >&2
}
verified_archive "$spandsp_archive" \
    'https://deb.debian.org/debian/pool/main/s/spandsp/spandsp_0.0.6+dfsg.orig.tar.xz' \
    '3dcdc611b8a119f1f26540d05e6279c4c1e5cd576271f6d45df431359fc190f9'
verified_archive "$tiff_archive" \
    'https://download-cache.osgeo.org/libtiff/tiff-4.7.2.tar.xz' \
    '4996f0c4f93094719b1ca5c6279b20e588773ba8a247533e486416fb662ddb88'
if (( fetch_only )); then
    exit 0
fi

object_dir="$build_root/build-static-${host:-native}"
source_dir="$object_dir/spandsp-source"
tiff_source="$object_dir/tiff-source"
tiff_build="$object_dir/tiff-build"
mkdir -p "$source_dir" "$tiff_source" "$tiff_build"
tar -xJf "$spandsp_archive" --strip-components=1 -C "$source_dir"
tar -xJf "$tiff_archive" --strip-components=1 -C "$tiff_source"
configure_args=(--disable-shared --enable-static)
export CFLAGS="${CFLAGS:--O2} -fPIC"
if [[ -n "$host" ]]; then
    configure_args+=(--host="$host")
    export CC="${CC:-$host-gcc}"
fi
(
    cd "$tiff_build"
    "$tiff_source/configure" "${configure_args[@]}" --enable-ccitt --disable-cxx \
        --disable-zlib --disable-libdeflate --disable-pixarlog --disable-jpeg \
        --disable-old-jpeg --disable-jbig --disable-lerc --disable-lzma \
        --disable-zstd --disable-webp --disable-opengl >&2
    make -C libtiff -j"${OPENFAX_BUILD_JOBS:-4}" libtiff.la >&2
)

export CPPFLAGS="-I$tiff_source/libtiff -I$tiff_build/libtiff ${CPPFLAGS:-}"
export LDFLAGS="-L$tiff_build/libtiff/.libs ${LDFLAGS:-}"
cd "$object_dir"
if [[ -n "$host" ]]; then
    # Configure cannot run its allocation test when cross compiling.
    export ac_cv_func_malloc_0_nonnull=yes ac_cv_func_realloc_0_nonnull=yes
    # The 0.0.6 Windows declarations otherwise emit DLL imports even in static objects.
    sed -i 's/^#if defined(_M_IX86)  ||  defined(_M_X64)$/#if !defined(OPENFAX_SPANDSP_STATIC) \&\& (defined(_M_IX86) || defined(_M_X64))/' \
        "$source_dir/src/spandsp/telephony.h"
    export CPPFLAGS="${CPPFLAGS:-} -include winsock2.h -DOPENFAX_SPANDSP_STATIC"
fi
"$source_dir/configure" "${configure_args[@]}" >&2
make -C src -j"${OPENFAX_BUILD_JOBS:-4}" libspandsp.la >&2
cp "$tiff_build/libtiff/.libs/libtiff.a" "$object_dir/src/.libs/libtiff.a"
printf '%s\n' "$object_dir/src/.libs"
