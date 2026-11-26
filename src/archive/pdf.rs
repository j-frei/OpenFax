//! Self-contained PDF 1.4 report with a one-bit image XObject for each fax raster.

use super::ReportStyle;
use crate::document::FaxPage;
use crate::Outcome;
use flate2::{write::ZlibEncoder, Compression};
use std::io::{self, Write};

const WIDTH: f64 = 595.0;
const HEIGHT: f64 = 842.0;

pub(super) fn write<'a>(
    output: &mut impl Write,
    attempt: &str,
    fields: &[(String, String)],
    note: &str,
    outcome: (&str, Outcome),
    style: &ReportStyle,
    images: impl Iterator<Item = (&'a FaxPage, String)>,
) -> io::Result<()> {
    let mut pdf = Pdf {
        output,
        offsets: vec![0; 3], // Catalog and pages root are written after the leaves.
        position: 0,
        pages: Vec::new(),
    };
    pdf.write_all(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")?;
    let font = pdf.add(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    )?;
    let bold = pdf.add(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
    )?;

    let resources = format!("/Font << /F1 {font} 0 R /F2 {bold} 0 R >>");
    let title = style
        .language
        .text("OpenFax transmission report", "OpenFax-Sendebericht");
    let mut content = Vec::new();
    let mut ordinal = 1;
    let mut y = start_page(&mut content, title, attempt, style, ordinal)?;
    let tint = match outcome.1 {
        Outcome::Confirmed => "0.90 0.95 0.93",
        Outcome::Partial | Outcome::Unconfirmed => "0.99 0.95 0.86",
        Outcome::Failed => "0.98 0.91 0.90",
    };
    writeln!(
        content,
        "{tint} rg 42 {} 511 31 re f 0.09 0.22 0.19 rg",
        y - 30.0
    )?;
    text(&mut content, 51.0, y - 19.0, "F2", 13, outcome.0)?;
    y -= 47.0;
    for (label, value) in fields {
        let lines = wrap(value, 64);
        let label = wrap(label, 28);
        let row_height = (lines.len().max(label.len()) as f64 * 13.0 + 11.0).min(143.0);
        if y - row_height < 65.0 {
            pdf.page(&content, &resources)?;
            content.clear();
            ordinal += 1;
            y = start_page(&mut content, title, attempt, style, ordinal)?;
        }
        for (index, line) in label.iter().enumerate() {
            text(&mut content, 42.0, y - index as f64 * 13.0, "F2", 9, line)?;
        }
        for line in &lines {
            if y < 65.0 {
                pdf.page(&content, &resources)?;
                content.clear();
                ordinal += 1;
                y = start_page(&mut content, title, attempt, style, ordinal)?;
            }
            text(&mut content, 218.0, y, "F1", 9, line)?;
            y -= 13.0;
        }
        y -= label.len().saturating_sub(lines.len()) as f64 * 13.0;
        writeln!(content, "0.89 G 42 {} m 553 {} l S", y + 6.0, y + 6.0)?;
        y -= 11.0;
    }
    y -= 8.0;
    for line in wrap(note, 85) {
        if y < 65.0 {
            pdf.page(&content, &resources)?;
            content.clear();
            ordinal += 1;
            y = start_page(&mut content, title, attempt, style, ordinal)?;
        }
        text(&mut content, 42.0, y, "F1", 9, &line)?;
        y -= 13.0;
    }
    pdf.page(&content, &resources)?;

    for (page, caption) in images {
        let mut compressed = ZlibEncoder::new(Vec::new(), Compression::fast());
        compressed.write_all(page.bilevel_pixels())?;
        let image = pdf.stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 1 /Decode [1 0] /Filter /FlateDecode",
                page.width(), page.lines()
            ),
            &compressed.finish()?,
        )?;
        content.clear();
        ordinal += 1;
        let top = start_page(&mut content, &caption, attempt, style, ordinal)?;
        let (w, h) = page.print_aspect_ratio();
        let ratio = w as f64 / h as f64;
        let height = (top - 58.0).min((WIDTH - 84.0) / ratio);
        let width = height * ratio;
        let x = (WIDTH - width) / 2.0;
        let y = top - height;
        writeln!(
            content,
            "q {width:.4} 0 0 {height:.4} {x:.4} {y:.4} cm /Im Do Q"
        )?;
        pdf.page(
            &content,
            &format!("{resources} /XObject << /Im {image} 0 R >>"),
        )?;
    }
    pdf.finish()
}

fn start_page(
    output: &mut impl Write,
    title: &str,
    attempt: &str,
    style: &ReportStyle,
    ordinal: usize,
) -> io::Result<f64> {
    writeln!(output, "0.10 0.26 0.22 rg")?;
    for (index, line) in wrap(&style.header, 84).iter().take(2).enumerate() {
        text(output, 42.0, 812.0 - index as f64 * 11.0, "F1", 9, line)?;
    }
    text(output, 42.0, 774.0, "F2", 19, title)?;
    let label = style.language.text("Attempt", "Vorgang");
    text(output, 42.0, 755.0, "F1", 9, &format!("{label} {attempt}"))?;
    writeln!(
        output,
        "0.62 0.73 0.69 RG 42 742 m 553 742 l S 42 45 m 553 45 l S"
    )?;
    for (index, line) in wrap(&style.footer, 78).iter().take(2).enumerate() {
        text(output, 42.0, 31.0 - index as f64 * 10.0, "F1", 8, line)?;
    }
    text(output, 529.0, 31.0, "F2", 9, &ordinal.to_string())?;
    Ok(723.0)
}

fn text(w: &mut impl Write, x: f64, y: f64, font: &str, size: u8, s: &str) -> io::Result<()> {
    write!(w, "BT /{font} {size} Tf {x} {y} Td (")?;
    for ch in s.chars() {
        match ch {
            '(' | ')' | '\\' => write!(w, "\\{ch}")?,
            ' '..='~' => write!(w, "{ch}")?,
            '\u{a0}'..='\u{ff}' => write!(w, "\\{:03o}", ch as u32)?,
            _ if ch.is_whitespace() => w.write_all(b" ")?,
            _ => write!(w, "[U+{:04X}]", ch as u32)?,
        }
    }
    writeln!(w, ") Tj ET")
}

fn wrap(s: &str, max: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut width = 0;
    for word in s.split_whitespace() {
        let word_width = word.chars().map(display_width).sum::<usize>();
        if width != 0 {
            if width + 1 + word_width > max {
                lines.push(String::new());
                width = 0;
            } else {
                lines.last_mut().unwrap().push(' ');
                width += 1;
            }
        }
        for ch in word.chars() {
            let size = display_width(ch);
            if width + size > max {
                lines.push(String::new());
                width = 0;
            }
            lines.last_mut().unwrap().push(ch);
            width += size;
        }
    }
    lines
}

fn display_width(ch: char) -> usize {
    if matches!(ch, ' '..='~' | '\u{a0}'..='\u{ff}') {
        1
    } else {
        10
    }
}

struct Pdf<'a, W> {
    output: &'a mut W,
    offsets: Vec<u64>,
    position: u64,
    pages: Vec<usize>,
}

impl<W: Write> Write for Pdf<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.output.write(bytes)?;
        self.position += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

impl<W: Write> Pdf<'_, W> {
    fn begin_object(&mut self, id: usize) -> io::Result<()> {
        if id == self.offsets.len() {
            self.offsets.push(0);
        }
        self.offsets[id] = self.position;
        writeln!(self, "{id} 0 obj")
    }

    fn object(&mut self, id: usize, data: &[u8]) -> io::Result<()> {
        self.begin_object(id)?;
        self.write_all(data)?;
        self.write_all(b"\nendobj\n")
    }

    fn add(&mut self, data: &[u8]) -> io::Result<usize> {
        let id = self.offsets.len();
        self.object(id, data)?;
        Ok(id)
    }

    fn stream(&mut self, dictionary: &str, bytes: &[u8]) -> io::Result<usize> {
        let id = self.offsets.len();
        self.begin_object(id)?;
        writeln!(self, "<< /Length {} {dictionary} >>\nstream", bytes.len())?;
        self.write_all(bytes)?;
        self.write_all(b"\nendstream\nendobj\n")?;
        Ok(id)
    }

    fn page(&mut self, content: &[u8], resources: &str) -> io::Result<()> {
        let stream = self.stream("", content)?;
        let page = self.add(
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] /Resources << {resources} >> /Contents {stream} 0 R >>").as_bytes()
        )?;
        self.pages.push(page);
        Ok(())
    }

    fn finish(mut self) -> io::Result<()> {
        self.object(1, b"<< /Type /Catalog /Pages 2 0 R >>")?;
        let kids = self
            .pages
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        self.object(
            2,
            format!(
                "<< /Type /Pages /Count {} /Kids [{kids}] >>",
                self.pages.len()
            )
            .as_bytes(),
        )?;
        let xref = self.position;
        let offsets = std::mem::take(&mut self.offsets);
        let size = offsets.len();
        write!(self, "xref\n0 {size}\n0000000000 65535 f \n")?;
        for offset in offsets.into_iter().skip(1) {
            writeln!(self, "{offset:010} 00000 n ")?;
        }
        writeln!(
            self,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
        )
    }
}
