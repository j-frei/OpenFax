//! Baseline bilevel TIFF for SpanDSP. See TIFF 6.0 §3 and §8.

use super::FaxPage;
use std::io::{self, Write};

pub(super) fn write(pages: &[FaxPage], mut output: impl Write) -> io::Result<()> {
    // Each IFD is followed by its two resolution rationals and one strip.
    const ENTRY_COUNT: u16 = 13;
    const IFD_BYTES: u32 = 2 + ENTRY_COUNT as u32 * 12 + 4;
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const RATIONAL: u16 = 5;

    output.write_all(b"II\x2a\x00\x08\x00\x00\x00")?;
    let mut offset = 8u32;
    for (index, page) in pages.iter().enumerate() {
        let size = page.raster.len() as u32;
        let resolution = offset + IFD_BYTES;
        let strip = resolution + 16;
        // TIFF IFD offsets must be on a word boundary. Fax rows are already aligned.
        let next = strip + size;
        let entries = [
            (254u16, LONG, 2), // Page of a multi-page document.
            (256, LONG, page.width() as u32),
            (257, LONG, page.lines() as u32),
            (258, SHORT, 1), // Bits per sample.
            (259, SHORT, 1), // Uncompressed.
            (262, SHORT, 0), // White is zero.
            (266, SHORT, 1), // Most significant bit first.
            (273, LONG, strip),
            (278, LONG, page.lines() as u32),
            (279, LONG, size),
            (282, RATIONAL, resolution),
            (283, RATIONAL, resolution + 8),
            (296, SHORT, 2), // Resolution unit is inches.
        ];
        assert_eq!(entries.len(), usize::from(ENTRY_COUNT));
        output.write_all(&ENTRY_COUNT.to_le_bytes())?;
        for (tag, kind, value) in entries {
            output.write_all(&tag.to_le_bytes())?;
            output.write_all(&kind.to_le_bytes())?;
            output.write_all(&1u32.to_le_bytes())?;
            output.write_all(&value.to_le_bytes())?;
        }
        let next_ifd = if index + 1 == pages.len() { 0 } else { next };
        output.write_all(&next_ifd.to_le_bytes())?;
        for value in [
            page.resolution.pixels_per_inch() as u32,
            1,
            page.resolution.lines_per_inch() as u32,
            1,
        ] {
            output.write_all(&value.to_le_bytes())?;
        }
        output.write_all(&page.raster)?;
        offset = next;
    }
    Ok(())
}
