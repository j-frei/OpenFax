//! User-configured text rendered at the top and bottom of the fax raster.

use super::{FaxPage, Resolution};
use crate::datetime::{DateTimeStyle, FormattedDateTime};
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use serde::{Deserialize, Serialize};
use std::{io, sync::OnceLock};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprintPlacement {
    #[default]
    FitPage,
    Overlay,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprintFont {
    #[default]
    Hack,
    UbuntuLight,
}

impl ImprintFont {
    pub const ALL: [Self; 2] = [Self::UbuntuLight, Self::Hack];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hack => "Hack",
            Self::UbuntuLight => "Ubuntu Light",
        }
    }

    fn font(self) -> &'static FontRef<'static> {
        static HACK: OnceLock<FontRef<'static>> = OnceLock::new();
        static UBUNTU_LIGHT: OnceLock<FontRef<'static>> = OnceLock::new();
        let (cache, data) = match self {
            Self::Hack => (&HACK, epaint_default_fonts::HACK_REGULAR),
            Self::UbuntuLight => (&UBUNTU_LIGHT, epaint_default_fonts::UBUNTU_LIGHT),
        };
        cache.get_or_init(|| FontRef::try_from_slice(data).expect("bundled imprint font"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImprintMargins {
    pub sides_mm: u8,
    pub top_mm: u8,
    pub bottom_mm: u8,
}

impl ImprintMargins {
    pub const MAX_MM: u8 = 30;

    fn edge_mm(self, edge: Edge) -> u8 {
        match edge {
            Edge::Top => self.top_mm,
            Edge::Bottom => self.bottom_mm,
        }
    }
}

impl Default for ImprintMargins {
    fn default() -> Self {
        Self {
            sides_mm: 10,
            top_mm: 10,
            bottom_mm: 10,
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Top,
    Bottom,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Imprint {
    /// Left-aligned header (the original single-field template).
    pub header: String,
    pub header_center: String,
    pub header_right: String,
    /// Left-aligned footer (the original single-field template).
    pub footer: String,
    pub footer_center: String,
    pub footer_right: String,
    pub sender_name: String,
    pub sender_phone: String,
    pub placement: ImprintPlacement,
    pub font: ImprintFont,
    /// Preferred size in points. Long lines can shrink to fit.
    pub font_size_pt: u8,
    pub margins: ImprintMargins,
    /// White backdrop opacity for overlay mode. Zero preserves the original ink.
    pub overlay_backdrop_percent: u8,
}

impl Imprint {
    pub const MIN_FONT_SIZE_PT: u8 = 7;
    pub const DEFAULT_FONT_SIZE_PT: u8 = 12;
    pub const MAX_FONT_SIZE_PT: u8 = 24;
}

impl Default for Imprint {
    fn default() -> Self {
        Self {
            header: String::new(),
            header_center: String::new(),
            header_right: String::new(),
            footer: String::new(),
            footer_center: String::new(),
            footer_right: String::new(),
            sender_name: String::new(),
            sender_phone: String::new(),
            placement: ImprintPlacement::default(),
            font: ImprintFont::default(),
            font_size_pt: Self::DEFAULT_FONT_SIZE_PT,
            margins: ImprintMargins::default(),
            overlay_backdrop_percent: 0,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PageImprint {
    pub template: Imprint,
    pub recipient_name: String,
    pub recipient_phone: String,
    pub device_name: String,
    pub date_time: DateTimeStyle,
}

impl PageImprint {
    pub(super) fn bands(
        &self,
        resolution: Resolution,
        page: usize,
        total: usize,
        stamp: &FormattedDateTime,
    ) -> io::Result<[Band; 2]> {
        let [header, footer] = self.expanded(page, total, stamp)?;
        Ok([
            Band::new(
                header.each_ref().map(String::as_str),
                resolution,
                &self.template,
                Edge::Top,
            )?,
            Band::new(
                footer.each_ref().map(String::as_str),
                resolution,
                &self.template,
                Edge::Bottom,
            )?,
        ])
    }

    pub(super) fn reserved_lines(
        &self,
        grid: Resolution,
        stamp: &FormattedDateTime,
    ) -> io::Result<usize> {
        let margins = self.template.margins;
        if [margins.sides_mm, margins.top_mm, margins.bottom_mm]
            .into_iter()
            .any(|mm| mm > ImprintMargins::MAX_MM)
        {
            return Err(invalid(format!(
                "Fax imprint margins must be between 0 and {} mm",
                ImprintMargins::MAX_MM
            )));
        }
        if !(Imprint::MIN_FONT_SIZE_PT..=Imprint::MAX_FONT_SIZE_PT)
            .contains(&self.template.font_size_pt)
        {
            return Err(invalid(format!(
                "Fax imprint font size must be between {} and {} pt",
                Imprint::MIN_FONT_SIZE_PT,
                Imprint::MAX_FONT_SIZE_PT
            )));
        }
        if self.template.overlay_backdrop_percent > 100 {
            return Err(invalid(
                "Fax imprint backdrop opacity must be between 0 and 100 percent",
            ));
        }
        if self.template.placement == ImprintPlacement::Overlay {
            return Ok(0);
        }
        // Page numbers are always nonempty, so their final values only affect
        // the text width, never whether a band needs to be reserved.
        let lines = self
            .expanded(1, 1, stamp)?
            .into_iter()
            .zip([Edge::Top, Edge::Bottom])
            .filter(|(line, _)| line.iter().any(|text| !text.trim().is_empty()))
            .map(|(_, edge)| {
                band_height(grid, self.template.font_size_pt) + edge_inset(grid, margins, edge)
            })
            .sum();
        Ok(lines)
    }

    fn expanded(
        &self,
        page: usize,
        total: usize,
        stamp: &FormattedDateTime,
    ) -> io::Result<[[String; 3]; 2]> {
        let expand = |template: &str| self.expand(template, page, total, stamp);
        Ok([
            [
                expand(&self.template.header)?,
                expand(&self.template.header_center)?,
                expand(&self.template.header_right)?,
            ],
            [
                expand(&self.template.footer)?,
                expand(&self.template.footer_center)?,
                expand(&self.template.footer_right)?,
            ],
        ])
    }

    fn expand(
        &self,
        template: &str,
        page: usize,
        total: usize,
        stamp: &FormattedDateTime,
    ) -> io::Result<String> {
        let mut out = String::new();
        let mut chars = template.chars().peekable();
        while let Some(ch) = chars.next() {
            if !matches!(ch, '$' | '%') {
                out.push(ch);
                continue;
            }
            if chars.peek() == Some(&ch) {
                chars.next();
                out.push(ch);
                continue;
            }
            let mut token = String::new();
            while chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                token.push(chars.next().unwrap());
            }
            match token.as_str() {
                "" => out.push(ch),
                "date" => out.push_str(&stamp.date),
                "time" => {
                    out.push_str(&stamp.time);
                    out.push(' ');
                    out.push_str(&stamp.zone);
                }
                "timezone" => out.push_str(&stamp.zone),
                "datetime" => out.push_str(&stamp.timestamp()),
                "phone_dest" => out.push_str(&self.recipient_phone),
                "name_dest" => out.push_str(&self.recipient_name),
                "phone_sender" => out.push_str(&self.template.sender_phone),
                "name_sender" => out.push_str(&self.template.sender_name),
                "device" => out.push_str(&self.device_name),
                "cur_page" => out.push_str(&page.to_string()),
                "total_page" | "total_pages" => out.push_str(&total.to_string()),
                _ => return Err(invalid(format!("Unknown fax imprint token {ch}{token}"))),
            }
            if out.len() > 4096 {
                return Err(invalid("Fax imprint is too long"));
            }
        }
        Ok(out)
    }
}

pub(super) struct Band {
    bytes: Vec<u8>,
    backdrops: Vec<Backdrop>,
}

impl Band {
    fn new(fields: [&str; 3], grid: Resolution, imprint: &Imprint, edge: Edge) -> io::Result<Self> {
        let stride = grid.width() / 8;
        let fields = fields.map(str::trim);
        if fields.iter().all(|text| text.is_empty()) {
            return Ok(Self {
                bytes: Vec::new(),
                backdrops: Vec::new(),
            });
        }
        if fields
            .into_iter()
            .any(|text| text.len() > 4096 || text.chars().any(char::is_control))
        {
            return Err(invalid("Fax header and footer must each fit on one line"));
        }
        let font = imprint.font.font();
        let runs = fields.map(|text| text.chars().map(|c| font.glyph_id(c)).collect::<Vec<_>>());
        if runs.iter().flatten().any(|g| g.0 == 0) {
            return Err(invalid(format!(
                "Fax imprint contains a character unavailable in {}",
                imprint.font.label()
            )));
        }
        let dpi_x = grid.pixels_per_inch();
        let dpi_y = grid.lines_per_inch();
        let height = band_height(grid, imprint.font_size_pt);
        let inset = edge_inset(grid, imprint.margins, edge);
        let top = if matches!(edge, Edge::Top) { inset } else { 0 };
        let side = pixels_for_mm(imprint.margins.sides_mm, dpi_x);
        let has_backdrop =
            imprint.placement == ImprintPlacement::Overlay && imprint.overlay_backdrop_percent > 0;
        let padding_x = pixels_for_mm(1, dpi_x);
        let padding_y = pixels_for_mm(1, dpi_y);
        let text_margin = side + if has_backdrop { padding_x } else { 0 };
        let mut backdrops = Vec::new();
        let mut bytes = vec![0; stride * (height + inset)];
        // ab_glyph scale is ascent minus descent. Specify the horizontal and
        // vertical scale independently so the fax's non-square pels print normally.
        let (scale, starts) = (Imprint::MIN_FONT_SIZE_PT..=imprint.font_size_pt)
            .rev()
            .map(|pt| PxScale {
                x: pt as f32 * dpi_x as f32 / 72.0,
                y: pt as f32 * dpi_y as f32 / 72.0,
            })
            .find_map(|scale| {
                let scaled = font.as_scaled(scale);
                let widths = runs.each_ref().map(|run| {
                    let advances = run.iter().map(|&id| scaled.h_advance(id)).sum::<f32>();
                    let kerning = run
                        .windows(2)
                        .map(|pair| scaled.kern(pair[0], pair[1]))
                        .sum::<f32>();
                    advances + kerning
                });
                aligned_starts(
                    widths,
                    grid.width() as f32,
                    text_margin as f32,
                    (dpi_x / 6) as f32,
                )
                .map(|starts| (scale, starts))
            })
            .ok_or_else(|| invalid("Fax imprint is too long for one line"))?;
        let scaled = font.as_scaled(scale);
        let baseline = (height as f32 - scale.y) / 2.0 + scaled.ascent();
        for (glyphs, mut cursor) in runs.into_iter().zip(starts) {
            let mut previous = None;
            let (mut left, mut right) = (grid.width(), 0);
            let (mut first_line, mut end_line) = (height, 0);
            for id in glyphs {
                if let Some(previous) = previous {
                    cursor += scaled.kern(previous, id);
                }
                if let Some(outline) =
                    font.outline_glyph(id.with_scale_and_position(scale, point(cursor, baseline)))
                {
                    let bounds = outline.px_bounds();
                    outline.draw(|x, y, coverage| {
                        let x = bounds.min.x as i32 + x as i32;
                        let y = bounds.min.y as i32 + y as i32;
                        if coverage >= 0.4
                            && x >= text_margin as i32
                            && (x as usize) < grid.width() - text_margin
                            && y >= 0
                            && (y as usize) < height
                        {
                            let (x, y) = (x as usize, y as usize);
                            bytes[(top + y) * stride + x / 8] |= 0x80 >> (x % 8);
                            left = left.min(x);
                            right = right.max(x + 1);
                            first_line = first_line.min(y);
                            end_line = end_line.max(y + 1);
                        }
                    });
                }
                cursor += scaled.h_advance(id);
                previous = Some(id);
            }
            if has_backdrop && left < right {
                let padded_top = first_line.saturating_sub(padding_y);
                let padded_end = (end_line + padding_y).min(height);
                backdrops.push(Backdrop::new(
                    left.saturating_sub(padding_x).max(side),
                    (right + padding_x).min(grid.width() - side),
                    top + padded_top,
                    padded_end - padded_top,
                    imprint.overlay_backdrop_percent,
                ));
            }
        }
        Ok(Self { bytes, backdrops })
    }

    fn overlay(self, target: &mut [u8], stride: usize) {
        for backdrop in self.backdrops {
            backdrop.lighten(target, stride);
        }
        for (pixel, ink) in target.iter_mut().zip(self.bytes) {
            *pixel |= ink;
        }
    }
}

struct Backdrop {
    left: usize,
    right: usize,
    top: usize,
    height: usize,
    clear_bits: [u8; 4],
}

impl Backdrop {
    fn new(left: usize, right: usize, top: usize, height: usize, opacity: u8) -> Self {
        // The ordered 4×4 pattern clears a fraction of the black pels to
        // approximate white alpha over a bilevel page. It leaves white pels
        // alone, and a full-opacity backdrop clears the entire rectangle.
        const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        let levels = if opacity == 100 {
            16
        } else {
            ((u16::from(opacity) * 16 + 50) / 100).clamp(1, 15) as u8
        };
        let clear_bits = BAYER.map(|row| {
            let nibble = row
                .into_iter()
                .fold(0, |bits, rank| (bits << 1) | u8::from(rank < levels));
            (nibble << 4) | nibble
        });
        Self {
            left,
            right,
            top,
            height,
            clear_bits,
        }
    }

    fn lighten(self, target: &mut [u8], stride: usize) {
        let first = self.left / 8;
        let end = self.right.div_ceil(8);
        let left_mask = u8::MAX >> (self.left % 8);
        let right_mask = u8::MAX << ((8 - self.right % 8) % 8);
        for (y, row) in target
            .chunks_exact_mut(stride)
            .skip(self.top)
            .take(self.height)
            .enumerate()
        {
            let clear = self.clear_bits[y % self.clear_bits.len()];
            let row = &mut row[first..end];
            let last = row.len() - 1;
            row[0] &= !(clear & left_mask & if last == 0 { right_mask } else { u8::MAX });
            if last > 0 {
                for byte in &mut row[1..last] {
                    *byte &= !clear;
                }
                row[last] &= !(clear & right_mask);
            }
        }
    }
}

fn aligned_starts(widths: [f32; 3], width: f32, margin: f32, gap: f32) -> Option<[f32; 3]> {
    let starts = [
        margin,
        (width - widths[1]) / 2.0,
        width - margin - widths[2],
    ];
    let mut minimum_start = margin;
    for (start, text_width) in starts.into_iter().zip(widths).filter(|(_, w)| *w > 0.0) {
        if start < minimum_start || start > width - margin - text_width {
            return None;
        }
        minimum_start = start + text_width + gap;
    }
    Some(starts)
}

fn band_height(grid: Resolution, font_size_pt: u8) -> usize {
    let default = usize::from(Imprint::DEFAULT_FONT_SIZE_PT);
    let size = usize::from(font_size_pt).max(default);
    grid.lines_per_inch() * size / (3 * default)
}

fn pixels_for_mm(mm: u8, dpi: usize) -> usize {
    (usize::from(mm) * dpi * 10).div_ceil(254)
}

fn edge_inset(grid: Resolution, margins: ImprintMargins, edge: Edge) -> usize {
    pixels_for_mm(margins.edge_mm(edge), grid.lines_per_inch())
}

pub(super) fn apply(
    page: &mut FaxPage,
    [mut header, footer]: [Band; 2],
    placement: ImprintPlacement,
    remaining: &mut usize,
) -> io::Result<()> {
    match placement {
        ImprintPlacement::FitPage => {
            if header.bytes.is_empty() {
                page.raster.extend(footer.bytes);
            } else {
                header.bytes.append(&mut page.raster);
                header.bytes.extend(footer.bytes);
                page.raster = header.bytes;
            }
        }
        ImprintPlacement::Overlay => {
            let minimum = header.bytes.len() + footer.bytes.len();
            // Very short source images need enough rows to hold both lines.
            if page.raster.len() < minimum {
                super::consume_raster_bytes(remaining, minimum - page.raster.len())?;
                page.raster.resize(minimum, 0);
            }
            let footer_start = page.raster.len() - footer.bytes.len();
            let stride = page.width() / 8;
            header.overlay(&mut page.raster, stride);
            footer.overlay(&mut page.raster[footer_start..], stride);
        }
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_page_and_identity_tokens_and_preserves_literals() {
        let imprint = PageImprint {
            template: Imprint {
                sender_name: "Müller".into(),
                sender_phone: "12345".into(),
                ..Imprint::default()
            },
            recipient_name: "Empfang".into(),
            recipient_phone: "67890".into(),
            device_name: "Büro".into(),
            date_time: DateTimeStyle::default(),
        };
        let time = DateTimeStyle::default().format(1795615200).unwrap();
        assert_eq!(
            imprint.expand("%date %time %name_sender %phone_sender %name_dest %phone_dest %device $cur_page/$total_page %% $$", 2, 3, &time).unwrap(),
            "2026-11-25 14:00:00 UTC Müller 12345 Empfang 67890 Büro 2/3 % $"
        );
        assert_eq!(
            imprint
                .expand("$datetime $cur_page/$total_page", 2, 3, &time)
                .unwrap(),
            imprint
                .expand("%datetime %cur_page/%total_page", 2, 3, &time)
                .unwrap(),
        );
        assert!(imprint.expand("%mistyped", 1, 1, &time).is_err());
        assert!(Band::new(
            [&"W".repeat(500), "", ""],
            Resolution::Fine,
            &Imprint::default(),
            Edge::Top,
        )
        .is_err());
    }

    #[test]
    fn overlay_keeps_existing_pixels_while_fit_reserves_room() {
        let grid = Resolution::Fine;
        let stride = grid.width() / 8;
        let mut raw = b"P4\n1728 2448\n".to_vec();
        let image = raw.len();
        raw.resize(image + stride * 2448, 0);
        raw[image] = 0x80;
        let mut imprint = PageImprint::default();
        let time = DateTimeStyle::default().format(1795615200).unwrap();
        let render = |imprint: &PageImprint| {
            crate::document::prepare_rasters_imprinted(&raw, grid, imprint, &time).unwrap()
        };
        let plain = render(&imprint);
        imprint.template.header = "Fax header".into();
        imprint.template.footer = "Fax footer".into();
        let fit = render(&imprint);
        imprint.template.placement = ImprintPlacement::Overlay;
        let overlay = render(&imprint);
        let original = &plain.pages()[0];
        let overlaid = &overlay.pages()[0];
        let fitted = &fit.pages()[0];
        assert_eq!(overlaid.lines(), original.lines());
        assert_ne!(overlaid.bilevel_pixels(), original.bilevel_pixels());
        assert!(overlaid
            .bilevel_pixels()
            .iter()
            .zip(original.bilevel_pixels())
            .all(|(&combined, &original)| combined & original == original));
        assert_ne!(fitted.bilevel_pixels(), overlaid.bilevel_pixels());
        assert!(fitted.lines() <= grid.lines_per_inch() * 2970 / 254);
    }

    #[test]
    fn page_numbers_and_raster_bands_are_embedded_for_all_frontends() {
        let imprint = PageImprint {
            template: Imprint {
                header: "%name_dest".into(),
                header_right: "Page $cur_page/$total_page".into(),
                footer_right: "%date".into(),
                ..Imprint::default()
            },
            recipient_name: "Büro".into(),
            ..PageImprint::default()
        };
        let raw = b"P4
8 2
\x00\x00P4
8 2
\x00\x00";
        for grid in [Resolution::Standard, Resolution::Dpi1200] {
            let raster = crate::document::prepare_rasters_imprinted(
                raw,
                grid,
                &imprint,
                &DateTimeStyle::default().format(1795615200).unwrap(),
            )
            .unwrap();
            let [page1, page2] = raster.pages() else {
                panic!("expected two pages")
            };
            let end = (band_height(grid, imprint.template.font_size_pt)
                + edge_inset(grid, imprint.template.margins, Edge::Top))
                * grid.width()
                / 8;
            let halves = |band: &[u8]| {
                let half_stride = grid.width() / 16;
                let left = band
                    .chunks_exact(half_stride * 2)
                    .flat_map(|row| &row[..half_stride])
                    .copied()
                    .collect::<Vec<_>>();
                let right = band
                    .chunks_exact(half_stride * 2)
                    .flat_map(|row| &row[half_stride..])
                    .copied()
                    .collect::<Vec<_>>();
                (left, right)
            };
            let (left, right) = halves(&page1.bilevel_pixels()[..end]);
            let (next_left, next_right) = halves(&page2.bilevel_pixels()[..end]);
            assert!(left.iter().any(|&b| b != 0));
            assert!(right.iter().any(|&b| b != 0));
            assert_eq!(left, next_left);
            assert_ne!(right, next_right);
            let (footer_left, footer_right) =
                halves(&page1.bilevel_pixels()[page1.bilevel_pixels().len() - end..]);
            assert!(footer_left.iter().all(|&b| b == 0));
            assert!(footer_right.iter().any(|&b| b != 0));
            assert!(page1.lines() <= grid.lines_per_inch() * 2970 / 254);
        }
    }

    #[test]
    fn old_templates_remain_left_aligned_and_colliding_fields_fail() {
        let old: Imprint = serde_json::from_str(r#"{"header":"Sender","footer":"Date"}"#).unwrap();
        assert_eq!(old.header, "Sender");
        assert!(old.header_center.is_empty());
        assert!(old.header_right.is_empty());
        assert_eq!(old.footer, "Date");
        assert!(old.footer_center.is_empty());
        assert!(old.footer_right.is_empty());
        assert_eq!(old.font, ImprintFont::Hack);
        let text = "W".repeat(100);
        assert_eq!(old.margins, ImprintMargins::default());
        assert_eq!(old.overlay_backdrop_percent, 0);
        let render = |fields| Band::new(fields, Resolution::Fine, &old, Edge::Top);
        assert!(render([&text, "", ""]).is_ok());
        assert!(render([&text, &text, ""]).is_err());
        assert!(render([&text, "", &text]).is_err());
    }

    #[test]
    fn center_is_anchored_to_page_with_uneven_side_fields() {
        assert_eq!(
            aligned_starts([90.0, 80.0, 215.0], 1000.0, 20.0, 20.0),
            Some([20.0, 460.0, 765.0]),
        );
        assert!(aligned_starts([430.0, 80.0, 0.0], 1000.0, 20.0, 20.0).is_none());
        assert!(aligned_starts([0.0, 80.0, 430.0], 1000.0, 20.0, 20.0).is_none());
    }

    #[test]
    fn center_only_lines_reserve_space_and_use_the_selected_font() {
        let mut imprint = PageImprint::default();
        imprint.template.header_center = "%name_sender".into();
        imprint.template.footer_center = "$cur_page/$total_page".into();
        imprint.template.sender_name = "Fax Zürich".into();
        let stamp = FormattedDateTime::default();
        for grid in [Resolution::Standard, Resolution::Fine] {
            assert_eq!(
                imprint.reserved_lines(grid, &stamp).unwrap(),
                2 * (band_height(grid, imprint.template.font_size_pt)
                    + edge_inset(grid, imprint.template.margins, Edge::Top))
            );
            imprint.template.font = ImprintFont::Hack;
            let hack = imprint.bands(grid, 1, 3, &stamp).unwrap();
            imprint.template.font = ImprintFont::UbuntuLight;
            let ubuntu = imprint.bands(grid, 1, 3, &stamp).unwrap();
            for (hack, ubuntu) in hack.into_iter().zip(ubuntu) {
                assert_ne!(hack.bytes, ubuntu.bytes);
                let stride = grid.width() / 8;
                let half = stride / 2;
                assert!(ubuntu
                    .bytes
                    .chunks_exact(stride)
                    .any(|row| row[half - 8..half].iter().any(|&b| b != 0)));
                assert!(ubuntu
                    .bytes
                    .chunks_exact(stride)
                    .any(|row| row[half..half + 8].iter().any(|&b| b != 0)));
            }
        }
    }

    #[test]
    fn configured_insets_stay_clear_in_both_placement_modes() {
        let grid = Resolution::Fine;
        let stride = grid.width() / 8;
        let margins = ImprintMargins {
            sides_mm: 14,
            top_mm: 7,
            bottom_mm: 17,
        };
        let mut imprint = PageImprint {
            template: Imprint {
                header: "Sender".into(),
                footer_right: "Page".into(),
                margins,
                ..Imprint::default()
            },
            ..PageImprint::default()
        };
        let stamp = FormattedDateTime::default();
        let top = edge_inset(grid, margins, Edge::Top);
        let bottom = edge_inset(grid, margins, Edge::Bottom);
        let side = pixels_for_mm(margins.sides_mm, grid.pixels_per_inch());
        assert_eq!((side, top, bottom), (112, 55, 132));
        let [header, footer] = imprint.bands(grid, 1, 1, &stamp).unwrap();
        assert_eq!(
            imprint.reserved_lines(grid, &stamp).unwrap(),
            (header.bytes.len() + footer.bytes.len()) / stride
        );
        assert!(header.bytes[..top * stride].iter().all(|&b| b == 0));
        assert!(footer.bytes[footer.bytes.len() - bottom * stride..]
            .iter()
            .all(|&b| b == 0));
        for row in header
            .bytes
            .chunks_exact(stride)
            .chain(footer.bytes.chunks_exact(stride))
        {
            for x in (0..side).chain(grid.width() - side..grid.width()) {
                assert_eq!(row[x / 8] & (128 >> (x % 8)), 0);
            }
        }
        imprint.template.placement = ImprintPlacement::Overlay;
        assert_eq!(imprint.reserved_lines(grid, &stamp).unwrap(), 0);
        imprint.template.margins.top_mm = ImprintMargins::MAX_MM + 1;
        assert!(imprint.reserved_lines(grid, &stamp).is_err());
    }

    #[test]
    fn overlay_backdrop_clears_half_of_black_ink_before_drawing_glyphs() {
        let grid = Resolution::Standard;
        let stride = grid.width() / 8;
        let mut imprint = Imprint {
            placement: ImprintPlacement::Overlay,
            overlay_backdrop_percent: 50,
            ..Imprint::default()
        };
        let render =
            |imprint: &Imprint| Band::new(["", "Sender", ""], grid, imprint, Edge::Top).unwrap();
        let band = render(&imprint);
        let glyphs = band.bytes.clone();
        let [backdrop] = band.backdrops.as_slice() else {
            panic!("expected one backdrop behind the center field");
        };
        let first_row = backdrop.top * stride;
        let inside = first_row + backdrop.left.div_ceil(8);
        let mut black = vec![255; glyphs.len()];
        band.overlay(&mut black, stride);
        assert!(black[..first_row].iter().all(|&b| b == 255));
        assert_eq!(black[first_row], 255);
        assert_eq!(black[inside].count_ones(), 4);
        assert_eq!(black[first_row + stride - 1], 255);
        assert!(black
            .iter()
            .zip(&glyphs)
            .all(|(&combined, &ink)| combined & ink == ink));

        let mut white = vec![0; glyphs.len()];
        render(&imprint).overlay(&mut white, stride);
        assert_eq!(white, glyphs);
        imprint.overlay_backdrop_percent = 100;
        let mut opaque = vec![255; glyphs.len()];
        render(&imprint).overlay(&mut opaque, stride);
        assert_eq!(opaque[inside], 0);
        let separate =
            Band::new(["Sender", "   ", "Page 1"], grid, &imprint, Edge::Bottom).unwrap();
        let [left, right] = separate.backdrops.as_slice() else {
            panic!("expected separate backdrops for the two visible fields");
        };
        assert!(left.right < grid.width() / 2 && grid.width() / 2 < right.left);
        let blank = Band::new(["", "  ", ""], grid, &imprint, Edge::Top).unwrap();
        assert!(blank.backdrops.is_empty() && blank.bytes.is_empty());
        imprint.placement = ImprintPlacement::FitPage;
        assert!(render(&imprint).backdrops.is_empty());
    }

    #[test]
    fn configured_font_size_changes_ink_and_fit_page_reservation() {
        let grid = Resolution::Fine;
        let mut imprint = PageImprint::default();
        imprint.template.header = "Sender".into();
        let stamp = FormattedDateTime::default();
        let normal = imprint.reserved_lines(grid, &stamp).unwrap();
        let ink = |imprint: &PageImprint| {
            let [header, _] = imprint.bands(grid, 1, 1, &stamp).unwrap();
            header
                .bytes
                .iter()
                .map(|byte| byte.count_ones())
                .sum::<u32>()
        };
        let default_ink = ink(&imprint);
        imprint.template.font_size_pt = 20;
        assert!(imprint.reserved_lines(grid, &stamp).unwrap() > normal);
        assert!(ink(&imprint) > default_ink);
        imprint.template.font_size_pt = 8;
        assert!(ink(&imprint) < default_ink);
    }

    #[test]
    fn backdrop_masks_partial_bytes_on_both_sides() {
        let mut raster = [255; 3];
        Backdrop::new(3, 19, 0, 1, 100).lighten(&mut raster, 3);
        assert_eq!(raster, [0b1110_0000, 0, 0b0001_1111]);
    }
}
