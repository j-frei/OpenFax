# Production readiness

OpenFax targets Windows and Linux x86-64 on a trusted network. SIP uses UDP, with RTP for G.711 and UDPTL for T.38. [Live and simulated test results](design.md#initial-hardware-fax-attempts) describe the verified scope.

## Publish a release

- After a successful push to `main` or a manual run, download `openfax-release-package` from the run's **Artifacts** section. It contains both platforms' binaries, locked sources, notices, and checksums. [GitHub Actions](https://github.com/j-frei/OpenFax/actions/workflows/ci.yml)
- Test the portable builds on clean Windows and Linux installations. Exercise startup, file selection, report opening, and credential storage.
- Verify `SHA256SUMS`, `BUILDINFO.txt`, and an offline build from the packaged source. Confirm the assets exclude local profiles and fax data and include the [third-party notices](../third-party/README.md).
- Push a tag matching both Cargo package versions, such as `v0.3.0`. Review the CI draft before publishing. Preview tags such as `v0.2.0-preview.1` produce pre-releases for manual installation. The desktop updater follows stable releases.

## Follow-up qualification

- Retest multi-page G.711 and audio-first T.38 with an independent ECM-capable receiver. Check busy calls, interruption, resolution fallback, received page quality, and report fidelity.
- Persist sanitized events during calls and make incomplete archives recoverable without redialing. Verify recovery after process termination, full disks, and failed writes. Test archive permissions, backup, and restore.
- Qualify desktop updates on both platforms, including corrupted downloads, replacement failures, restart, and privilege prompts. Define Windows signing and updater signature verification.
- Qualify a successor to the current [MSYS2 MINGW64 build environment](build-spandsp.md#windows). [MSYS2 deprecation notice](https://www.msys2.org/news/#2026-10-24-mingw64-deprecation-update)

Later work includes secure SIP and media, structured CLI progress, native grayscale and color, and portable archives with optional signing, timestamps, or separate recipient evidence.
