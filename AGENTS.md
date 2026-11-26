# OpenFax development conventions

- Build an independent, fully open-source Rust fax application for Windows and Linux. The project is GPL-3.0-or-later.
- Connect directly to the FRITZ!Box over the local Ethernet network. Use SIP with G.711 PCMA or T.38 through the same reusable workflow.
- Send multi-page PDFs without a mandatory cover sheet. Produce self-contained PDF transmission reports with images of every submitted fax page.
- Archive source documents, submitted fax images, protocol logs, transmission metadata and SHA-256 checksums locally. The application has no cloud dependencies or telemetry.
- Keep transport, call control, document conversion, evidence, and the interface modular. Retain raw backend status codes and distinguish prepared pages, uncertain submission, and remote T.30 confirmation. Keep unknown results explicit and avoid automatic retries after ambiguous delivery.
- Keep the CLI and desktop UI as consumers of reusable library workflows and typed progress. Keep desktop toolkit and OS credential storage dependencies out of the core. Treat protocol confirmation and recipient acknowledgment as distinct evidence.
- Source wire constants and label hardware observations with the model and firmware when available. Keep synthetic tests and hardware evidence distinguishable. Use authorized routers and recipient numbers for live tests. Hardware-free tests must run in Windows and Linux CI.
- Check formatting, Clippy, tests and release builds. Keep Cargo.lock and the Rust toolchain pinned. Add regression tests for protocol and evidence changes.
- Render PDFs in process with the Hayro dependency. Use the core raster pipeline for preview, transmission, and the page images in reports.
- Negotiate SIP resolution and ECM in T.30 before sending image data. Record requested quality, the chosen raster, peer acceptance and final fax outcome separately.
- Statically link the pinned open-source modem into the desktop distribution. Keep endpoint settings and report presentation out of transmitted document rasters.
- Render explicit fax header and footer templates in the selected room-making or overlay mode before TIFF encoding. Keep desktop SIP passwords in the OS credential store or in memory for the current session. Keep them out of settings files, archive metadata and logs. Keep GUI language and report language independently configurable.
- Keep GitHub release checks in the desktop app. Build updater assets in CI, verify the download size and SHA-256, and require operator approval before replacing the executable. Keep fax operations usable offline.
