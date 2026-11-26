//! Offline PDF rendering and preparation of the exact fax raster pages.

mod grayscale;
mod imprint;
#[cfg(test)]
use crate::datetime::FormattedDateTime;
pub use imprint::{Imprint, ImprintFont, ImprintMargins, ImprintPlacement, PageImprint};
mod pdf;
mod tiff;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const FAX_WIDTH: usize = 1728;
#[cfg(test)]
const ROW_BYTES: usize = FAX_WIDTH / 8;
pub(crate) const HORIZONTAL_DPI: usize = 203;
const RENDER_MAX_EDGE: usize = 2448;
const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_PDF_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) fn pdf_size_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "PDF exceeds the 128 MiB input limit",
    )
}

/// Bilevel 215 mm nominal fax grids from ITU-T T.4 §2.1 and Table 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Standard,
    Fine,
    Superfine,
    Dpi300,
    R16,
    Dpi300x600,
    Dpi400x800,
    Dpi600,
    Dpi600x1200,
    Dpi1200,
}

/// SIP resolution policy. Prefer caps quality and negotiates down in the same call.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResolutionPreference {
    Exact(Resolution),
    Prefer(Resolution),
    PreferFine,
    #[default]
    Automatic,
}

impl From<Resolution> for ResolutionPreference {
    fn from(resolution: Resolution) -> Self {
        Self::Exact(resolution)
    }
}

impl ResolutionPreference {
    pub fn primary(self) -> Resolution {
        match self {
            Self::Exact(resolution) | Self::Prefer(resolution) => resolution,
            Self::PreferFine => Resolution::Fine,
            Self::Automatic => Resolution::BEST_FIRST[0],
        }
    }

    pub(crate) fn fallback_resolutions(self) -> &'static [Resolution] {
        if matches!(self, Self::Exact(_)) {
            return &[];
        }
        let index = Resolution::BEST_FIRST
            .iter()
            .position(|&r| r == self.primary())
            .expect("supported resolution");
        &Resolution::BEST_FIRST[index + 1..]
    }

    pub(crate) fn label(self) -> String {
        match self {
            Self::Automatic => "Automatic".into(),
            Self::Exact(r) => format!("{} (strict)", r.label()),
            Self::Prefer(_) | Self::PreferFine => format!("Up to {}", self.primary().label()),
        }
    }
}

impl Resolution {
    /// Highest pixel density per unit area first for automatic negotiation.
    pub const BEST_FIRST: [Self; 10] = [
        Self::Dpi1200,
        Self::Dpi600x1200,
        Self::Dpi600,
        Self::Dpi400x800,
        Self::Dpi300x600,
        Self::R16,
        Self::Dpi300,
        Self::Superfine,
        Self::Fine,
        Self::Standard,
    ];

    pub fn identifier(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Fine => "fine",
            Self::Superfine => "superfine",
            Self::Dpi300 => "300x300",
            Self::R16 => "r16",
            Self::Dpi300x600 => "300x600",
            Self::Dpi400x800 => "400x800",
            Self::Dpi600 => "600x600",
            Self::Dpi600x1200 => "600x1200",
            Self::Dpi1200 => "1200x1200",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard R8 (203 x 98 dpi)",
            Self::Fine => "Fine R8 (203 x 196 dpi)",
            Self::Superfine => "R8 superfine (203 x 391 dpi)",
            Self::Dpi300 => "300 x 300 dpi",
            Self::R16 => "R16 (406 x 391 dpi)",
            Self::Dpi300x600 => "300 x 600 dpi",
            Self::Dpi400x800 => "400 x 800 dpi",
            Self::Dpi600 => "600 x 600 dpi",
            Self::Dpi600x1200 => "600 x 1200 dpi",
            Self::Dpi1200 => "1200 x 1200 dpi",
        }
    }

    pub fn pixels_per_inch(self) -> usize {
        match self {
            Self::Standard | Self::Fine | Self::Superfine => HORIZONTAL_DPI,
            Self::Dpi300 | Self::Dpi300x600 => 300,
            Self::R16 => 406,
            Self::Dpi400x800 => 400,
            Self::Dpi600 | Self::Dpi600x1200 => 600,
            Self::Dpi1200 => 1200,
        }
    }

    pub fn lines_per_inch(self) -> usize {
        match self {
            Self::Standard => 98,
            Self::Fine => 196,
            Self::Superfine | Self::R16 => 391,
            Self::Dpi300 => 300,
            Self::Dpi300x600 | Self::Dpi600 => 600,
            Self::Dpi400x800 => 800,
            Self::Dpi600x1200 | Self::Dpi1200 => 1200,
        }
    }

    pub fn width(self) -> usize {
        match self {
            Self::Standard | Self::Fine | Self::Superfine => FAX_WIDTH,
            Self::Dpi300 | Self::Dpi300x600 => 2592,
            Self::R16 | Self::Dpi400x800 => 3456,
            Self::Dpi600 | Self::Dpi600x1200 => 5184,
            Self::Dpi1200 => 10368,
        }
    }

    fn render_edge(self) -> usize {
        RENDER_MAX_EDGE.max(self.pixels_per_inch().max(self.lines_per_inch()) * 12)
    }
}

impl std::str::FromStr for Resolution {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::BEST_FIRST
            .into_iter()
            .find(|r| r.identifier() == value)
            .ok_or("unknown fax resolution")
    }
}

#[derive(Debug)]
pub struct PreparedRaster {
    pages: Vec<FaxPage>,
}

impl PreparedRaster {
    pub fn pages(&self) -> &[FaxPage] {
        &self.pages
    }

    /// Export the prepared rasters as a multi-page bilevel TIFF.
    pub fn write_tiff(&self, output: impl Write) -> io::Result<()> {
        tiff::write(&self.pages, output)
    }

    /// Create a new directory containing the modem TIFF and one PBM per page.
    pub fn write_bundle(&self, directory: &Path) -> io::Result<()> {
        fs::create_dir(directory)?;
        let mut created = Vec::new();
        let result = (|| {
            for (index, page) in self.pages.iter().enumerate() {
                let file = directory.join(format!("page-{:05}.pbm", index + 1));
                page.write_pbm(create_file(file, &mut created)?)?;
            }
            let mut tiff = std::io::BufWriter::new(create_file(
                directory.join("document.tiff"),
                &mut created,
            )?);
            self.write_tiff(&mut tiff)?;
            tiff.flush()?;
            Ok(())
        })();
        if result.is_err() {
            for file in created {
                let _ = fs::remove_file(file);
            }
            let _ = fs::remove_dir(directory);
        }
        result
    }
}

#[derive(Debug)]
pub struct FaxPage {
    raster: Vec<u8>,
    resolution: Resolution,
}

impl FaxPage {
    pub fn write_pbm(&self, mut output: impl Write) -> io::Result<()> {
        writeln!(output, "P4\n{} {}", self.width(), self.lines())?;
        output.write_all(&self.raster)
    }

    pub(crate) fn write_report_bitmap(&self, mut output: impl Write) -> io::Result<()> {
        // 1-bit top-down Windows BMP. A fax row already has DWORD alignment.
        const PIXEL_OFFSET: u32 = 62;
        output.write_all(b"BM")?;
        output.write_all(&(PIXEL_OFFSET + self.raster.len() as u32).to_le_bytes())?;
        output.write_all(&0u32.to_le_bytes())?;
        output.write_all(&PIXEL_OFFSET.to_le_bytes())?;
        let dib = [
            40,
            self.width() as u32,
            (-(self.lines() as i32)) as u32,
            0x0001_0001,
            0,
            self.raster.len() as u32,
            (self.resolution.pixels_per_inch() as u32 * 10_000 + 127) / 254,
            (self.resolution.lines_per_inch() as u32 * 10_000 + 127) / 254,
            2,
            0,
        ];
        for value in dib {
            output.write_all(&value.to_le_bytes())?;
        }
        output.write_all(&[255, 255, 255, 0, 0, 0, 0, 0])?;
        output.write_all(&self.raster)
    }

    pub(crate) fn print_aspect_ratio(&self) -> (usize, usize) {
        (
            self.width() * self.resolution.lines_per_inch(),
            self.lines() * self.resolution.pixels_per_inch(),
        )
    }

    pub fn width(&self) -> usize {
        self.resolution.width()
    }

    pub fn lines(&self) -> usize {
        self.raster.len() / (self.width() / 8)
    }

    /// Packed one-bit rows, MSB first, with white represented by zero.
    pub fn bilevel_pixels(&self) -> &[u8] {
        &self.raster
    }
}

/// Render a local PDF to the bilevel fax grid.
pub fn prepare_pdf_raster(pdf: &Path, resolution: Resolution) -> io::Result<PreparedRaster> {
    prepare_pdf_imprinted(pdf, resolution, &PageImprint::default(), 0)
}

pub fn prepare_pdf_imprinted(
    pdf: &Path,
    resolution: Resolution,
    imprint: &PageImprint,
    utc_unix_seconds: u64,
) -> io::Result<PreparedRaster> {
    pdf::prepare(
        &pdf::load(pdf)?,
        resolution,
        imprint,
        &imprint.date_time.format(utc_unix_seconds)?,
        &crate::workflow::Cancellation::default(),
    )
}

pub(crate) type ResolutionCandidate = (Resolution, PreparedRaster);

pub(crate) fn prepare_pdf_candidates(
    pdf: &Path,
    preference: ResolutionPreference,
    imprint: &PageImprint,
    utc_unix_seconds: u64,
    cancel: &crate::workflow::Cancellation,
) -> io::Result<(ResolutionCandidate, Vec<ResolutionCandidate>)> {
    cancel.check()?;
    let pdf = pdf::load(pdf)?;
    let stamp = imprint.date_time.format(utc_unix_seconds)?;
    let primary = preference.primary();
    let resolutions =
        std::iter::once(primary).chain(preference.fallback_resolutions().iter().copied());
    // Render each candidate independently. A large-job limit at an upper
    // resolution must not force a lower raster to upscale from a smaller image.
    let mut candidates = Vec::new();
    let mut remaining_bytes = MAX_DOCUMENT_BYTES * 3;
    for resolution in resolutions {
        cancel.check()?;
        let mut prepare = || -> io::Result<PreparedRaster> {
            let raster = pdf::prepare(&pdf, resolution, imprint, &stamp, cancel)?;
            let size = raster.pages().iter().map(|p| p.raster.len()).sum::<usize>();
            // Reserve the two lower grids independently so upper grids cannot
            // exhaust the space needed for a broadly compatible fallback.
            if !matches!(resolution, Resolution::Standard | Resolution::Fine) {
                remaining_bytes = remaining_bytes.checked_sub(size).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::FileTooLarge, "fax candidate budget exceeded")
                })?;
            }
            Ok(raster)
        };
        match prepare() {
            Ok(candidate) => {
                candidates.push((resolution, candidate));
            }
            Err(error)
                if !matches!(preference, ResolutionPreference::Exact(_))
                    && resolution != Resolution::Standard
                    && error.kind() == io::ErrorKind::FileTooLarge => {}
            Err(error) => return Err(error),
        }
    }
    let mut candidates = candidates.into_iter();
    let primary = candidates
        .next()
        .ok_or_else(|| invalid("no fax resolution fits the document"))?;
    Ok((primary, candidates.collect()))
}

fn create_file(path: PathBuf, created: &mut Vec<PathBuf>) -> io::Result<File> {
    let file = File::create_new(&path)?;
    created.push(path);
    Ok(file)
}

#[cfg(test)]
fn prepare_rasters(input: &[u8], resolution: Resolution) -> io::Result<PreparedRaster> {
    prepare_rasters_imprinted(
        input,
        resolution,
        &PageImprint::default(),
        &FormattedDateTime::default(),
    )
}

#[cfg(test)]
fn prepare_rasters_imprinted(
    mut input: &[u8],
    resolution: Resolution,
    imprint: &PageImprint,
    stamp: &FormattedDateTime,
) -> io::Result<PreparedRaster> {
    let mut originals = Vec::new();
    while !input.is_empty() {
        if originals.len() == usize::from(u16::MAX) {
            return Err(invalid("too many PDF pages"));
        }
        originals.push(Pbm::read(&mut input)?);
    }
    let total = originals.len();
    if total == 0 {
        return Err(invalid("PDF renderer produced no pages"));
    }
    let mut remaining = MAX_DOCUMENT_BYTES;
    let reserved = imprint.reserved_lines(resolution, stamp)?;
    let pages = originals
        .into_iter()
        .enumerate()
        .map(|(index, raster)| {
            let bands = imprint.bands(resolution, index + 1, total, stamp)?;
            consume_raster_bytes(&mut remaining, reserved * resolution.width() / 8)?;
            let mut page = raster.fit_fax_page(&mut remaining, resolution, reserved)?;
            imprint::apply(&mut page, bands, imprint.template.placement, &mut remaining)?;
            Ok(page)
        })
        .collect::<io::Result<_>>()?;
    Ok(PreparedRaster { pages })
}

fn consume_raster_bytes(remaining: &mut usize, bytes: usize) -> io::Result<()> {
    *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            "fax page images exceed the 64 MiB limit",
        )
    })?;
    Ok(())
}

#[cfg(test)]
struct Pbm<'a> {
    width: usize,
    height: usize,
    raster: &'a [u8],
}

#[cfg(test)]
impl<'a> Pbm<'a> {
    fn read(input: &mut &'a [u8]) -> io::Result<Self> {
        if token(input) != b"P4" {
            return Err(invalid("expected a binary P4 raster"));
        }
        let width = dimension(input)?;
        let height = dimension(input)?;
        let length = width.div_ceil(8) * height;
        if !input.first().is_some_and(u8::is_ascii_whitespace) || input.len() <= length {
            return Err(invalid("truncated PBM header or raster"));
        }
        let (raster, remaining) = input[1..].split_at(length);
        *input = remaining;
        Ok(Self {
            width,
            height,
            raster,
        })
    }

    #[cfg(test)]
    fn to_fax_page(&self, remaining: &mut usize, resolution: Resolution) -> io::Result<FaxPage> {
        self.fit_fax_page(remaining, resolution, 0)
    }

    fn fit_fax_page(
        &self,
        remaining_bytes: &mut usize,
        resolution: Resolution,
        reserved: usize,
    ) -> io::Result<FaxPage> {
        let PageLayout {
            width,
            offset,
            lines,
        } = PageLayout::new(
            self.width,
            self.height,
            resolution,
            reserved,
            remaining_bytes,
        )?;
        let row_bytes = resolution.width() / 8;
        let size = row_bytes * lines;
        let stride = self.width.div_ceil(8);
        let mut raster = vec![0; size];
        let sample_columns = (0..width)
            .map(|x| sample_center(x, width, self.width))
            .collect::<Vec<_>>();
        for (y, destination) in raster.chunks_exact_mut(row_bytes).enumerate() {
            let source_y = sample_center(y, lines, self.height);
            let row = &self.raster[source_y * stride..][..stride];
            for (x, &source_x) in sample_columns.iter().enumerate() {
                let bit = (row[source_x / 8] >> (7 - source_x % 8)) & 1;
                let destination_x = x + offset;
                destination[destination_x / 8] |= bit << (7 - destination_x % 8);
            }
        }
        Ok(FaxPage { raster, resolution })
    }
}

struct PageLayout {
    width: usize,
    offset: usize,
    lines: usize,
}

impl PageLayout {
    fn new(
        source_width: usize,
        source_height: usize,
        resolution: Resolution,
        reserved: usize,
        remaining_bytes: &mut usize,
    ) -> io::Result<Self> {
        let fax_width = resolution.width();
        let row_bytes = fax_width / 8;
        // Build a 215 mm nominal A4-class raster. Fit unusually tall input
        // inside one A4 scan length, preserving its physical aspect ratio.
        let x_dpi = resolution.pixels_per_inch() as u64;
        let y_dpi = resolution.lines_per_inch() as u64;
        let max_lines = y_dpi * 2970 / 254 - reserved as u64;
        let width_at_max_length =
            (max_lines * source_width as u64 * x_dpi / (source_height as u64 * y_dpi)).max(1);
        let width = source_width
            .min(fax_width)
            .min(width_at_max_length as usize);
        let offset = (fax_width - width) / 2;
        let denominator = source_width as u64 * resolution.pixels_per_inch() as u64;
        // The renderer returns square pixels. Fit the width and preserve the
        // physical aspect ratio on the fax's non-square pixel grid.
        let lines = ((source_height as u64 * width as u64 * resolution.lines_per_inch() as u64
            + denominator / 2)
            / denominator)
            .clamp(1, max_lines) as usize;
        consume_raster_bytes(remaining_bytes, lines * row_bytes)?;
        Ok(Self {
            width,
            offset,
            lines,
        })
    }
}

#[cfg(test)]
fn sample_center(coordinate: usize, extent: usize, source_extent: usize) -> usize {
    (2 * coordinate + 1) * source_extent / (2 * extent)
}

#[cfg(test)]
fn token<'a>(input: &mut &'a [u8]) -> &'a [u8] {
    loop {
        *input = input.trim_ascii_start();
        if !input.starts_with(b"#") {
            break;
        }
        let end = input
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
            .unwrap_or(input.len());
        *input = &input[end..];
    }
    let end = input
        .iter()
        .position(|byte| byte.is_ascii_whitespace() || *byte == b'#')
        .unwrap_or(input.len());
    let (value, remaining) = input.split_at(end);
    *input = remaining;
    value
}

#[cfg(test)]
fn dimension(input: &mut &[u8]) -> io::Result<usize> {
    std::str::from_utf8(token(input))
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (1..=Resolution::Dpi1200.render_edge()).contains(value))
        .ok_or_else(|| invalid("invalid PBM dimensions"))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
pub(crate) fn test_two_page_document_at(resolution: Resolution) -> PreparedRaster {
    let mut pbm = Vec::new();
    for moduli in [3, 5] {
        pbm.extend(b"P4\n1728 240\n");
        for row in 0..240 {
            let mut bytes = [0; ROW_BYTES];
            if row % moduli == 0 {
                bytes[44..100].fill(255);
            }
            pbm.extend(bytes);
        }
    }
    prepare_rasters(&pbm, resolution).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_bytes_survive_pbm_header_and_page_boundaries() {
        let input = b"P4\n# first page\n8 1\n\x20P4\n8 1\n\xff";
        let fax = prepare_rasters(input, Resolution::Standard).unwrap();
        assert_eq!(fax.pages().len(), 2);

        let mut preview = Vec::new();
        fax.pages()[0].write_pbm(&mut preview).unwrap();
        let page = Pbm::read(&mut preview.as_slice()).unwrap();
        assert_eq!((page.width, page.height), (1728, 1));
        let ink = page.raster.iter().map(|b| b.count_ones()).sum::<u32>();
        assert_eq!(ink, 1);
        let offset = (FAX_WIDTH - 8) / 2 + 2;
        assert_eq!(page.raster[offset / 8], 0x80 >> (offset % 8));
        assert_eq!(
            fax.pages()[1]
                .raster
                .iter()
                .map(|b| b.count_ones())
                .sum::<u32>(),
            8
        );
    }

    #[test]
    fn malformed_and_oversized_rasters_are_rejected() {
        for input in [
            b"".as_slice(),
            b"P4\n8 1\n",
            b"P4\n8 1\n\x00P4\n8 2\n\x00",
            b"P4\n0 1\n\x00",
            b"P4\n4294967295 1\n\x00",
            b"P1\n8 1\n00000000",
        ] {
            assert_eq!(
                prepare_rasters(input, Resolution::Standard)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        let page = Pbm::read(&mut b"P4\n8 1\n\xff".as_slice()).unwrap();
        assert!(page.to_fax_page(&mut 0, Resolution::Standard).is_err());
    }

    #[test]
    fn tall_sources_fit_an_a4_scan_length_in_every_mode() {
        let pixels = vec![0xff; 27 * 4800];
        let narrow = Pbm {
            width: 216,
            height: 4800,
            raster: &pixels,
        };
        for grid in Resolution::BEST_FIRST {
            let mut budget = MAX_DOCUMENT_BYTES;
            let page = narrow.to_fax_page(&mut budget, grid).unwrap();
            assert_eq!(page.width(), grid.width());
            assert!(
                page.lines() <= grid.lines_per_inch() * 2970 / 254,
                "{grid:?}"
            );
            assert!(page.bilevel_pixels().contains(&255), "{grid:?}");
        }
    }

    #[test]
    fn fax_grid_preserves_physical_aspect_ratio() {
        let raster = vec![u8::MAX; 200usize.div_ceil(8) * 203];
        let square_pixels = Pbm {
            width: 200,
            height: 203,
            raster: &raster,
        };
        let mut remaining_bytes = MAX_DOCUMENT_BYTES;
        for (resolution, lines) in [
            (Resolution::Standard, 98),
            (Resolution::Fine, 196),
            (Resolution::Superfine, 391),
        ] {
            let page = square_pixels
                .to_fax_page(&mut remaining_bytes, resolution)
                .unwrap();
            assert_eq!(page.lines(), lines);
            assert!(page.raster.chunks_exact(ROW_BYTES).all(|row| row
                .iter()
                .map(|b| b.count_ones())
                .sum::<u32>()
                == 200));
        }
    }
}
