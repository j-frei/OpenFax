//! Render PDF crop boxes to bounded bands and prepare the transmitted raster.

use super::{
    consume_raster_bytes, grayscale, imprint, invalid, pdf_size_error, PageImprint, PageLayout,
    PreparedRaster, Resolution, MAX_DOCUMENT_BYTES, MAX_PDF_BYTES,
};
use crate::{datetime::FormattedDateTime, workflow::Cancellation};
use hayro::{
    hayro_interpret::{util::TransformExt, InterpreterSettings},
    hayro_syntax::{page::Page, DecryptionError, LoadPdfError, Pdf},
    kurbo::Affine,
    vello_cpu::{
        color::palette::css::WHITE, Pixmap, RasterizerSettings, RenderContext, Resources,
        TargetInit,
    },
    RenderCache, RenderSettings,
};
use std::{
    fs::File,
    io::{self, Read},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    sync::Arc,
};

const MAX_BAND_PIXELS: usize = 4 * 1024 * 1024;

pub(super) fn load(path: &Path) -> io::Result<Pdf> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PDF input must be a regular file",
        ));
    }
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_PDF_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_PDF_BYTES {
        return Err(pdf_size_error());
    }
    catch_unwind(|| Pdf::new(Arc::new(data)))
        .map_err(|_| invalid("Hayro failed to parse the PDF"))?
        .map_err(|error| match error {
            LoadPdfError::Decryption(DecryptionError::PasswordProtected) => {
                invalid("PDF requires a password")
            }
            other => io::Error::new(
                io::ErrorKind::InvalidData,
                format!("could not open PDF: {other:?}"),
            ),
        })
}

pub(super) fn prepare(
    pdf: &Pdf,
    grid: Resolution,
    imprint: &PageImprint,
    stamp: &FormattedDateTime,
    cancel: &Cancellation,
) -> io::Result<PreparedRaster> {
    let total = pdf.pages().len();
    if total == 0 || total > usize::from(u16::MAX) {
        return Err(invalid("unsupported PDF page count"));
    }

    let reserved = imprint.reserved_lines(grid, stamp)?;
    let mut remaining = MAX_DOCUMENT_BYTES;
    let mut source_budget = MAX_DOCUMENT_BYTES * 8;
    let mut pages = Vec::with_capacity(total);
    for (index, page) in pdf.pages().iter().enumerate() {
        cancel.check()?;
        let (width, height, scale) = dimensions(page, grid.render_edge())?;
        source_budget = source_budget
            .checked_sub(width * height)
            .ok_or_else(|| too_large("rendered PDF exceeds the grayscale sample limit"))?;
        consume_raster_bytes(&mut remaining, reserved * grid.width() / 8)?;
        let layout = PageLayout::new(width, height, grid, reserved, &mut remaining)?;
        let bands = imprint.bands(grid, index + 1, total, stamp)?;
        let rows = page_rows(page, width, height, scale, cancel);
        let mut raster = grayscale::resample(rows, width, height, layout, grid)?;
        imprint::apply(
            &mut raster,
            bands,
            imprint.template.placement,
            &mut remaining,
        )?;
        pages.push(raster);
    }
    Ok(PreparedRaster { pages })
}

fn dimensions(page: &Page<'_>, edge: usize) -> io::Result<(usize, usize, f64)> {
    let (width, height) = page.render_dimensions();
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(invalid("invalid PDF crop box"));
    }
    let scale = edge as f64 / f64::from(width.max(height));
    let samples = |length| ((f64::from(length) * scale).ceil() as usize).clamp(1, edge);
    Ok((samples(width), samples(height), scale))
}

fn page_rows<'a>(
    page: &'a Page<'a>,
    width: usize,
    height: usize,
    scale: f64,
    cancel: &'a Cancellation,
) -> impl FnMut(usize, &mut [u8]) -> io::Result<()> + 'a {
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let transform = Affine::scale(scale) * page.initial_transform(true).to_kurbo();
    let band_height = (MAX_BAND_PIXELS / width).min(height);
    let mut band = Pixmap::new(0, 0);
    let mut resources = Resources::default();
    move |row, gray| {
        let y = row % band_height;
        if y == 0 {
            cancel.check()?;
            let top = row;
            let lines = band_height.min(height - top);
            band = catch_unwind(AssertUnwindSafe(|| {
                let mut context = RenderContext::new(width as u16, lines as u16);
                let shift = Affine::translate((0.0, -(top as f64)));
                hayro::render_into(
                    page,
                    &cache,
                    &interpreter,
                    &settings,
                    &mut context,
                    shift * transform,
                );
                context.flush();
                let mut bitmap = Pixmap::new(width as u16, lines as u16);
                context.render_with(
                    &mut bitmap,
                    &mut resources,
                    RasterizerSettings {
                        target_init: TargetInit::Clear(WHITE),
                        ..Default::default()
                    },
                );
                bitmap
            }))
            .map_err(|_| invalid("Hayro failed to render a PDF page"))?;
        }
        let rgba = &band.data_as_u8_slice()[y * width * 4..][..width * 4];
        for (sample, pixel) in gray.iter_mut().zip(rgba.chunks_exact(4)) {
            // The rasterizer composites the page against white. Use integer
            // luminance so conversion is consistent across architectures.
            let r = u32::from(pixel[0]);
            let g = u32::from(pixel[1]);
            let b = u32::from(pixel[2]);
            *sample = ((299 * r + 587 * g + 114 * b + 500) / 1000) as u8;
        }
        Ok(())
    }
}

fn too_large(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::FileTooLarge, message)
}
