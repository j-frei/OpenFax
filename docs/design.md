# Design and provenance

The CLI and desktop app share the Rust library's PDF preparation, SIP fax workflow, and archive verification. `openfax::workflow` runs synchronously and emits typed progress events through a callback. The desktop runs it on a worker thread. If archive finalization fails, the workflow returns the fax outcome separately so the caller can preserve the delivery status.

## SIP and fax media

- **SIP.** OpenFax registers over UDP with Digest authentication. `OpenFax sip-check` reads the password on standard input and removes its temporary contact without placing a call. SDP selects the media endpoint. [RFC 3261](https://www.rfc-editor.org/rfc/rfc3261) · [RFC 8760](https://www.rfc-editor.org/rfc/rfc8760) · [SDP offer/answer](https://www.rfc-editor.org/rfc/rfc3264) · [SDP syntax](https://www.rfc-editor.org/rfc/rfc8866)
- **G.711 PCMA.** OpenFax uses RTP payload type 8 with 160 samples at 8 kHz per 20 ms packet. The receiver uses a short sequence buffer and fills in missing audio. [RTP](https://www.rfc-editor.org/rfc/rfc3550) · [RTP audio/video profile](https://www.rfc-editor.org/rfc/rfc3551)
- **T.38.** The relay path uses version 0, transferred TCF, and UDPTL with aligned-PER primary and secondary IFP packets. OpenFax negotiates datagram limits and can send up to three secondary IFP packets per datagram. The audio-first path switches after the peer acknowledges its re-INVITE exchange. Automatic mode accepts the switch before sending the audio modem's DCS. [T.38](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-T.38-201511-I%21%21PDF-E&lang=e&type=items) · [T.38 SDP media type](https://www.rfc-editor.org/rfc/rfc3362) · [X.691 PER](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-X.691-202102-I%21%21PDF-E&lang=e&type=items)
- **Modem.** SpanDSP 0.0.6 receives the multi-page bilevel TIFF through its public C API. On remote hangup, OpenFax calls `t30_terminate` and lets the modem distinguish a final disconnect from an interrupted transfer. Delivery confirmation requires successful phase E completion and the expected transmit-page count. [SpanDSP 0.0.6 public T.30 header](https://codegraph.jelmer.uk/spandsp/0.0.6%2Bdfsg-2.2/src/spandsp/t30.h)

### Initial hardware fax attempts

Live tests used one local FRITZ!Box SIP registrar and its integrated fax. The model and firmware are unknown.

| Route | Live outcome |
| --- | --- |
| G.711 PCMA only | One-page retest completed with T.30 code 0. The operator confirmed receipt. |
| Audio-first T.38 | One- and two-page retests completed with T.30 code 0. The operator confirmed receipt, including both pages in order for the two-page job. |
| Direct T.38 | Initial SIP INVITE received 488 before fax media. The cause was not verified. |

An early audio-first attempt lacked sender-side phase E evidence even though the receiving device stored the page. Subsequent retests used the hangup handling described above. Separate live tests confirmed Standard and Fine at T.30 level. The peer advertised Fine with its Superfine capability flag clear. The unsupported Superfine attempt ended before image transfer.

Synthetic tests cover two-page G.711, direct T.38, and audio-first T.38, including busy and cancellation cases. Loopback also covers UDPTL redundancy recovery, ECM retransmission, and resolution fallback. These results describe the simulated peer, with independent receiver qualification still pending.

## Raster negotiation

The peer advertises capabilities in DIS. OpenFax selects a prepared raster inside the SpanDSP phase B callback, before the modem opens the TIFF. DCS commands a mode and CFR confirms training. The report distinguishes these observations from the final T.30 result. [ITU-T T.30 Table 2 and Annex A](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-T.30-200307-S%21%21PDF-E&lang=e&type=items) · [SpanDSP 0.0.6 phase B code](https://codegraph.jelmer.uk/spandsp/0.0.6%2Bdfsg-2.2/src/t30.c)

| CLI mode | Approximate dpi | Pels per line |
| --- | --- | --- |
| `standard` | 203 × 98 | 1728 |
| `fine` | 203 × 196 | 1728 |
| `superfine` | 203 × 391 | 1728 |
| `r16` | 406 × 391 | 3456 |

The other supported bilevel modes are `300x300`, `300x600`, `400x800`, `600x600`, `600x1200`, and `1200x1200`. Automatic uses the highest prepared grid supported by the peer. A fixed choice caps the quality and allows fallback unless `--strict-resolution` is set. Preparation limits can exclude high-resolution candidates from automatic or capped sends. [ITU-T T.4 §2.1 and Table 1](https://www.itu.int/ITU-T/recommendations/rec.aspx?rec=6476) · [SpanDSP 0.0.6 TIFF mapping](https://codegraph.jelmer.uk/spandsp/0.0.6%2Bdfsg-2.2/src/t4_tx.c)

The capability parser uses T.30 bits 15, 27, 41–45, and 105–109. The five extended grids with at least 600 lines per inch require ECM in OpenFax's compatibility policy. The 400 × 800 path also requires the shared 400/R16 capability bit. The pinned modem signals R16 using bit 43 and leaves the inch-based 400 × 400 bit 44 clear. T.30 permits equivalent metric and inch modes to interoperate where the peer supports them. Exact inch-based alternatives for Standard and Fine, exact 400 × 400, and native grayscale or color require backend work. [Capability and selection code](../src/media/t30.rs) · [ITU-T T.30 Table 2 and notes 12–13](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-T.30-200307-S%21%21PDF-E&lang=e&type=items)

## Offline document preparation

Hayro renders the PDF crop box and page rotation in process. OpenFax fits the grayscale result proportionally to the fax grid, thresholds it to bilevel, and applies any [fax imprint](desktop.md#settings-and-fax-imprints). The modem TIFF and PBM preview rasters contain the same pixels. PDFs are limited to 128 MiB and preparation bounds raster memory per candidate. [Hayro](https://github.com/LaurenzV/hayro) · [TIFF 6.0](https://www.itu.int/itudoc/itu-t/com16/tiff-fx/docs/tiff6.pdf)

### Image quality TODO

Compare resampling and threshold choices for pale text, photographs, and scanned originals. Measure small-text legibility on a receiving device and compare it with the prepared raster at Standard and Fine.

## Archive and report evidence

A completed archive contains the source PDF, prepared TIFF and PBM images, metadata, a sanitized protocol log, a PDF report with lossless images of the selected raster, and a SHA-256 manifest. The report records the dialed number, established media, peer capabilities, and T.30 outcome. It distinguishes prepared pages, uncertain submission, and protocol confirmation. Keep any recipient acknowledgment as separate evidence.

The manifest is written last. Run `OpenFax verify-archive ARCHIVE_DIR` to check files against a trusted copy of the manifest. OpenFax places one call per send. Review the evidence and corroborate with the recipient before resending after an uncertain outcome.
