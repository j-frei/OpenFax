# OpenFax

OpenFax is an open-source application for sending faxes over SIP on Windows and Linux.

It offers a desktop app, a CLI, and a shared, reusable Rust library.
Fax calls use G.711 PCMA audio or T.38, depending on the SIP peer.
The desktop app also provides a transmission report after the fax transmission.

Disclosure: This project is AI-generated with Codex.

## Get started

Download `OpenFax-Desktop` or `OpenFax` from the [GitHub releases](https://github.com/j-frei/OpenFax/releases), or sign in to GitHub and download `openfax-release-package` from the **Artifacts** section of a successful [CI run on `main`](https://github.com/j-frei/OpenFax/actions/workflows/ci.yml?query=branch%3Amain). The Windows binaries end in `.exe`. On Linux, make the downloaded binary executable with `chmod +x`.

For CLI commands, run `OpenFax --help`.

In the desktop app, add a SIP sending profile in **Settings**. Under **Send**, choose a PDF, enter the destination number, and preview the fax pages before sending.

<a href="docs/assets/ui-send.png"><img src="docs/assets/ui-send.png" width="640" alt="OpenFax Send screen with document and delivery settings beside a fax page preview"></a>

Once you start sending, the timeline shows the call’s progress. In this example, the call switches from G.711 audio to T.38 and negotiates Fine resolution and error correction.

<a href="docs/assets/ui-transmission.png"><img src="docs/assets/ui-transmission.png" width="640" alt="OpenFax transmission timeline showing a switch to T.38, Fine resolution, and ECM alongside the fax preview"></a>

After the call, open **History** to view the PDF transmission report.

## Build from source

The repository builds upon Rust 1.92.0. Build the CLI and library with `cargo build --locked --release`. Fax transmission in that build requires a compatible SpanDSP 0.0.6 shared library. For the desktop app or a CLI with the modem bundled, follow the [Linux and Windows build guide](docs/build-spandsp.md).

## Documentation

- [Desktop setup, credentials, fax templates, and updates](docs/desktop.md)
- [SIP design and transmission evidence](docs/design.md)
- [Preview status and production readiness](docs/production.md)
- [GPL-3.0-or-later license](LICENSE)
