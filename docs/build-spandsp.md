# Build the statically linked modem

The desktop and the CLI with `static-spandsp` embed SpanDSP 0.0.6 and libtiff 4.7.2. The fetch step verifies both source archives by SHA-256. [SpanDSP source](https://deb.debian.org/debian/pool/main/s/spandsp/) · [LibTIFF source](https://libtiff.gitlab.io/libtiff/releases/v4.7.2.html)

Run the commands from the repository root with Rust installed. The linked CLI uses `--linked` for `send-sip` and `media-check`.

## Linux

Install Bash, GNU Make, a C compiler, curl, and xz.

```sh
bash scripts/build-spandsp.sh --fetch-only target/native
cargo fetch --locked
cargo fetch --locked --manifest-path desktop/Cargo.toml
cargo build --offline --locked --release --manifest-path desktop/Cargo.toml
cargo build --offline --locked --release --features static-spandsp
cargo test --offline --locked --features static-spandsp -- --include-ignored
```

The full test suite uses loopback sockets. Run `desktop/target/release/OpenFax-Desktop` to launch the desktop app.

## Windows

Run these commands in MSYS2 MINGW64 with `cargo` and `rustup` on your `PATH`. Rust uses the `x86_64-pc-windows-gnu` target.

```sh
pacman -S --needed mingw-w64-x86_64-gcc mingw-w64-x86_64-binutils make curl xz
rustup target add x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
bash scripts/build-spandsp.sh --fetch-only target/native
cargo fetch --locked --target x86_64-pc-windows-gnu
cargo fetch --locked --target x86_64-pc-windows-gnu --manifest-path desktop/Cargo.toml
cargo build --offline --locked --release --target x86_64-pc-windows-gnu --manifest-path desktop/Cargo.toml
cargo build --offline --locked --release --target x86_64-pc-windows-gnu --features static-spandsp
```

The desktop executable is `desktop/target/x86_64-pc-windows-gnu/release/OpenFax-Desktop.exe`.

Cargo looks for MSYS2 Bash on `PATH`. To select a specific installation, set `OPENFAX_NATIVE_BASH` to its absolute Windows path, such as `C:/msys64/usr/bin/bash.exe`.
The icon build uses `windres.exe` from MINGW64. `WINDRES` can point to a specific executable.

## Offline sources and native archives

The release's `openfax-source.tar.gz` includes locked Rust dependencies and both native sources in `target/native`. Extract it and run the corresponding offline build commands above, skipping the fetch steps. To reuse the native inputs from a source checkout, keep the two source archives in `target/native`.

For prebuilt static libraries, set `OPENFAX_SPANDSP_LIB_DIR` to the directory containing `libspandsp.a`. Place `libtiff.a` alongside it or set `OPENFAX_TIFF_LIB_DIR`.
