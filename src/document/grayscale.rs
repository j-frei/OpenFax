//! Area resampling and thresholding for the packed fax raster.

use super::{FaxPage, PageLayout, Resolution};
use std::{io, ops::Range};

/// Integer span of one output pel, in units of 1 / output extent.
struct Span {
    start: usize,
    end: usize,
    unit: usize,
}

impl Span {
    fn new(index: usize, source_extent: usize, output_extent: usize) -> Self {
        Self {
            start: index * source_extent,
            end: (index + 1) * source_extent,
            unit: output_extent,
        }
    }

    fn samples(&self) -> Range<usize> {
        self.start / self.unit..self.end.div_ceil(self.unit)
    }

    fn weight(&self, sample: usize) -> u32 {
        let start = sample * self.unit;
        ((start + self.unit).min(self.end) - start.max(self.start)) as u32
    }
}

pub(super) fn resample(
    mut read_row: impl FnMut(usize, &mut [u8]) -> io::Result<()>,
    width: usize,
    height: usize,
    layout: PageLayout,
    grid: Resolution,
) -> io::Result<FaxPage> {
    // On the 0–255 gray scale this keeps dark text and drops light fills.
    // Apply it after area averaging, so subpixel lines contribute before
    // the raster is reduced to one bit and no halftone pattern is generated.
    const INK_LIMIT: u64 = 196;
    let cutoff = INK_LIMIT * width as u64 * height as u64;
    let stride = grid.width() / 8;
    let mut raster = vec![0; stride * layout.lines];
    let horizontal: Vec<_> = (0..layout.width)
        .map(|x| Span::new(x, width, layout.width))
        .collect();
    let mut source_row = vec![0; width];
    // Vertical weights sum to at most the source height (<=14,400).
    let mut accumulated = vec![0u32; width];
    let mut next_row = 0;
    for (y, destination) in raster.chunks_exact_mut(stride).enumerate() {
        let vertical = Span::new(y, height, layout.lines);
        accumulated.fill(0);
        for source_y in vertical.samples() {
            // Adjacent spans can share one already-read source row.
            if source_y == next_row {
                read_row(source_y, &mut source_row)?;
                next_row += 1;
            }
            let weight = vertical.weight(source_y);
            for (total, &sample) in accumulated.iter_mut().zip(&source_row) {
                *total += u32::from(sample) * weight;
            }
        }
        for (x, span) in horizontal.iter().enumerate() {
            let coverage: u64 = span
                .samples()
                .map(|sample| u64::from(accumulated[sample]) * u64::from(span.weight(sample)))
                .sum();
            if coverage < cutoff {
                let x = x + layout.offset;
                destination[x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    Ok(FaxPage {
        raster,
        resolution: grid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_thin_strokes_before_thresholding_and_keeps_flat_fills_uniform() {
        let layout = PageLayout {
            width: 4,
            offset: 0,
            lines: 1,
        };
        let input = [
            0, 255, 240, 240, 168, 168, 255, 255, 255, 255, 240, 240, 168, 168, 255, 255,
        ];
        let row = |index: usize, target: &mut [u8]| {
            target.copy_from_slice(&input[index * 8..][..8]);
            Ok(())
        };
        let page = resample(row, 8, 2, layout, Resolution::Fine).unwrap();
        assert_eq!(page.raster[0], 0b1010_0000);
    }
}
