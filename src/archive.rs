//! Local transmission archives and printable reports.

use crate::document::{
    pdf_size_error, prepare_pdf_candidates, PreparedRaster, Resolution, ResolutionCandidate,
    ResolutionPreference, MAX_PDF_BYTES,
};
use crate::media::Mode;
use crate::sip::SipFaxResult;
use crate::Outcome;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    German,
}

impl Language {
    pub fn text<'a>(self, english: &'a str, german: &'a str) -> &'a str {
        match self {
            Self::English => english,
            Self::German => german,
        }
    }
}

/// Optional display text for the locally archived PDF, separate from fax image data.
#[derive(Clone, Debug, Default, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReportStyle {
    pub language: Language,
    pub header: String,
    pub footer: String,
}

pub struct PendingArchive {
    directory: PathBuf,
    attempt: Attempt,
    prepared: PreparedRaster,
    prepared_resolution: Resolution,
    fallbacks: Vec<ResolutionCandidate>,
    style: ReportStyle,
    date_time: crate::datetime::DateTimeStyle,
}

fn fallback_directory(resolution: Resolution) -> String {
    format!("prepared-{}", resolution.identifier())
}

#[derive(Serialize)]
struct Attempt {
    schema: u8,
    id: String,
    openfax_version: &'static str,
    backend: &'static str,
    prepared_at_unix_seconds: u64,
    router: SocketAddr,
    sip_mode: Mode,
    prepared_vertical_dpi: usize,
    prepared_resolution: Resolution,
    requested_quality: String,
    fallback_resolutions: Vec<Resolution>,
    destination: String,
    source_filename: String,
}

#[derive(Debug)]
pub struct ArchivedResult {
    pub directory: PathBuf,
    pub delivery: Outcome,
    pub error: Option<String>,
}

impl ArchivedResult {
    pub fn report_path(&self) -> PathBuf {
        self.directory.join("report.pdf")
    }
}

#[derive(Serialize)]
struct Summary<'a> {
    attempt: &'a Attempt,
    finished_at_unix_seconds: u64,
    expected_pages: usize,
    delivery: Outcome,
    omitted_protocol_events: usize,
    error: Option<String>,
    release_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sip: Option<&'a SipFaxResult>,
    pages: Vec<PageRecord>,
}

#[derive(Serialize)]
struct PageRecord {
    number: usize,
    submission: &'static str,
    raster: String,
    report_image: String,
}

impl PendingArchive {
    /// Snapshot a SIP attempt and retain the exact TIFF given to the modem.
    pub fn prepare_sip(
        root: &Path,
        source: &Path,
        peer: SocketAddr,
        mode: Mode,
        destination: &str,
    ) -> io::Result<Self> {
        Self::prepare_sip_with_resolution(
            root,
            source,
            peer,
            mode,
            destination,
            Resolution::Standard,
        )
    }

    /// Snapshot a SIP attempt and prepare its rasters at the requested resolution.
    pub fn prepare_sip_with_resolution(
        root: &Path,
        source: &Path,
        peer: SocketAddr,
        mode: Mode,
        destination: &str,
        resolution: Resolution,
    ) -> io::Result<Self> {
        Self::prepare_sip_with_preference(root, source, peer, mode, destination, resolution.into())
    }

    /// Snapshot one PDF and precompute the monochrome candidates for the SIP call.
    pub fn prepare_sip_with_preference(
        root: &Path,
        source: &Path,
        peer: SocketAddr,
        mode: Mode,
        destination: &str,
        preference: ResolutionPreference,
    ) -> io::Result<Self> {
        Self::prepare_for(
            root,
            source,
            peer,
            mode,
            destination,
            preference,
            &Default::default(),
        )
    }

    pub(crate) fn prepare_for(
        root: &Path,
        source: &Path,
        peer: SocketAddr,
        mode: Mode,
        destination: &str,
        preference: ResolutionPreference,
        presentation: &crate::workflow::SendPresentation,
    ) -> io::Result<Self> {
        let input = source.metadata()?;
        if !input.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fax source must be a regular file",
            ));
        }
        if input.len() > MAX_PDF_BYTES {
            return Err(pdf_size_error());
        }
        let source_file = File::open(source)?;
        let started = unix_seconds()?;
        let mut random = [0u8; 12];
        getrandom::fill(&mut random)
            .map_err(|_| io::Error::other("OS random generator unavailable"))?;
        fs::create_dir_all(root)?;
        let id = format!("{started}-{}", crate::hex(&random));
        let directory = root.join(&id);
        let builder = DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&directory)?;
        let result = (|| {
            let mut snapshot = File::create_new(directory.join("source.pdf"))?;
            if io::copy(&mut source_file.take(MAX_PDF_BYTES + 1), &mut snapshot)? > MAX_PDF_BYTES {
                return Err(pdf_size_error());
            }
            snapshot.sync_all()?;
            drop(snapshot);
            let ((resolution, prepared), fallbacks) = prepare_pdf_candidates(
                &directory.join("source.pdf"),
                preference,
                &presentation.imprint,
                started,
                &presentation.cancel,
            )?;
            prepared.write_bundle(&directory.join("prepared"))?;
            for (resolution, candidate) in &fallbacks {
                candidate.write_bundle(&directory.join(fallback_directory(*resolution)))?;
            }
            let attempt = Attempt {
                schema: 3,
                id,
                openfax_version: env!("CARGO_PKG_VERSION"),
                backend: "sip_fax",
                prepared_at_unix_seconds: started,
                router: peer,
                sip_mode: mode,
                prepared_vertical_dpi: resolution.lines_per_inch(),
                prepared_resolution: resolution,
                requested_quality: preference.label(),
                fallback_resolutions: fallbacks
                    .iter()
                    .map(|(resolution, _)| *resolution)
                    .collect(),
                destination: destination.to_owned(),
                source_filename: source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            };
            write_json(&directory.join("attempt.json"), &attempt)?;
            Ok((attempt, resolution, prepared, fallbacks))
        })();
        match result {
            Ok((attempt, prepared_resolution, prepared, fallbacks)) => Ok(Self {
                directory,
                attempt,
                prepared,
                prepared_resolution,
                fallbacks,
                style: presentation.report.clone(),
                date_time: presentation.report_date_time,
            }),
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                Err(error)
            }
        }
    }

    pub fn with_report_style(mut self, style: ReportStyle) -> Self {
        self.style = style;
        self
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Primary fax raster. SIP may select another candidate during phase B.
    pub fn prepared_raster(&self) -> &PreparedRaster {
        &self.prepared
    }

    pub(crate) fn fallback_tiffs(&self) -> (Resolution, Vec<(Resolution, PathBuf)>) {
        let paths = self
            .fallbacks
            .iter()
            .map(|(resolution, _)| {
                (
                    *resolution,
                    self.directory
                        .join(fallback_directory(*resolution))
                        .join("document.tiff"),
                )
            })
            .collect();
        (self.prepared_resolution, paths)
    }

    /// Finalize a SIP attempt using signaling and T.30 evidence.
    pub fn finish_sip(self, result: io::Result<SipFaxResult>) -> io::Result<ArchivedResult> {
        let sip = result.as_ref().ok();
        if sip.is_some_and(|sip| sip.mode != self.attempt.sip_mode) {
            return Err(invalid("SIP media mode does not match the archive"));
        }
        let fallback = sip
            .and_then(|sip| sip.t30.as_ref())
            .and_then(|status| status.raster.selected_fallback());
        let (prepared, raster_directory) = if let Some(resolution) = fallback {
            (
                self.fallbacks
                    .iter()
                    .find_map(|(r, candidate)| (*r == resolution).then_some(candidate))
                    .ok_or_else(|| invalid("SIP result selected an unavailable fallback"))?,
                fallback_directory(resolution),
            )
        } else {
            (&self.prepared, String::from("prepared"))
        };
        let delivery = sip.map_or(Outcome::Failed, |sip| sip.delivery);
        let submission = if delivery == Outcome::Confirmed {
            "confirmed_by_t30"
        } else if delivery != Outcome::Failed && sip.is_some_and(|sip| sip.media_packets_sent != 0)
        {
            "submission_unknown"
        } else {
            "not_submitted"
        };
        let summary = Summary {
            attempt: &self.attempt,
            finished_at_unix_seconds: unix_seconds()?,
            expected_pages: prepared.pages().len(),
            delivery,
            omitted_protocol_events: sip.map_or(0, |sip| sip.omitted_protocol_events),
            error: result
                .as_ref()
                .err()
                .map(ToString::to_string)
                .or_else(|| sip.and_then(|sip| sip.error.clone())),
            release_error: sip
                .filter(|sip| !sip.cleanup_errors.is_empty())
                .map(|sip| sip.cleanup_errors.join(" / ")),
            sip,
            pages: (1..=prepared.pages().len())
                .map(|number| PageRecord {
                    number,
                    submission,
                    raster: format!("{raster_directory}/page-{number:05}.pbm"),
                    report_image: format!("report-pages/page-{number:05}.bmp"),
                })
                .collect(),
        };
        self.write_files(&summary, prepared)?;
        Ok(ArchivedResult {
            directory: self.directory,
            delivery,
            error: summary.error.or(summary.release_error),
        })
    }

    fn write_files(&self, summary: &Summary<'_>, prepared: &PreparedRaster) -> io::Result<()> {
        let root = &self.directory;
        write_json(&root.join("metadata.json"), summary)?;
        let mut protocol = BufWriter::new(File::create_new(root.join("protocol.jsonl"))?);
        if let Some(sip) = summary.sip {
            for event in &sip.protocol {
                serde_json::to_writer(&mut protocol, event)?;
                protocol.write_all(b"\n")?;
            }
        }
        protocol.flush()?;
        fs::create_dir(root.join("report-pages"))?;
        let mut paths: Vec<&str> = vec![
            "source.pdf",
            "attempt.json",
            "metadata.json",
            "protocol.jsonl",
            "report.pdf",
            "prepared/document.tiff",
        ];
        let mut candidate_paths = Vec::new();
        for (page, record) in prepared.pages().iter().zip(&summary.pages) {
            page.write_report_bitmap(File::create_new(root.join(&record.report_image))?)?;
            paths.push(record.report_image.as_str());
            candidate_paths.push(format!("prepared/page-{:05}.pbm", record.number));
            for (resolution, _) in &self.fallbacks {
                let directory = fallback_directory(*resolution);
                candidate_paths.push(format!("{directory}/page-{:05}.pbm", record.number));
            }
        }
        for (resolution, _) in &self.fallbacks {
            let directory = fallback_directory(*resolution);
            candidate_paths.push(format!("{directory}/document.tiff"));
        }
        paths.extend(candidate_paths.iter().map(String::as_str));
        let mut report = BufWriter::new(File::create_new(root.join("report.pdf"))?);
        write_report(
            &mut report,
            summary,
            prepared,
            root,
            &self.style,
            self.date_time,
        )?;
        report.flush()?;

        paths.sort_unstable();
        let part = root.join("SHA256SUMS.part");
        let mut checksums = BufWriter::new(File::create_new(&part)?);
        for name in paths {
            let digest = file_sha256(&root.join(name))?;
            writeln!(checksums, "{digest}  {name}")?;
        }
        checksums.flush()?;
        checksums.get_ref().sync_all()?;
        drop(checksums);
        fs::rename(part, root.join("SHA256SUMS"))
    }
}

/// Verify the files listed in a completed OpenFax archive's checksum manifest.
pub fn verify(directory: &Path) -> io::Result<usize> {
    let directory = directory.canonicalize()?;
    let manifest = local_file(&directory, Path::new("SHA256SUMS"))?;
    let mut reader = BufReader::new(File::open(manifest)?);
    let mut names = std::collections::BTreeSet::new();
    let mut line = String::new();
    loop {
        line.clear();
        if (&mut reader).take(512).read_line(&mut line)? == 0 {
            break;
        }
        let (digest, name) = line
            .strip_suffix('\n')
            .and_then(|line| line.split_once("  "))
            .ok_or_else(|| invalid("malformed SHA256SUMS record"))?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || name.is_empty()
            || name.contains(['\\', ':', '\0'])
            || !names.insert(name.to_owned())
        {
            return Err(invalid("invalid SHA256SUMS record"));
        }
        let max_candidates = Resolution::BEST_FIRST.len();
        if names.len() > 5 + 2 * max_candidates + usize::from(u16::MAX) * (1 + max_candidates) {
            return Err(invalid("SHA256SUMS has too many entries"));
        }
        let file = local_file(&directory, Path::new(name))?;
        if file_sha256(&file)? != digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("SHA-256 mismatch for {name}"),
            ));
        }
    }
    for required in [
        "source.pdf",
        "attempt.json",
        "metadata.json",
        "protocol.jsonl",
    ] {
        if !names.contains(required) {
            return Err(invalid("SHA256SUMS is missing a required archive file"));
        }
    }
    #[derive(serde::Deserialize)]
    struct PageCount {
        expected_pages: u16,
        attempt: ManifestAttempt,
    }

    #[derive(serde::Deserialize)]
    struct ManifestAttempt {
        backend: String,
        #[serde(default = "legacy_schema")]
        schema: u8,
        prepared_resolution: Option<Resolution>,
        #[serde(default)]
        fallback_resolutions: Vec<Resolution>,
        prepared_vertical_dpi: Option<usize>,
        #[serde(default)]
        standard_fallback_prepared: bool,
        #[serde(default)]
        fine_fallback_prepared: bool,
    }
    fn legacy_schema() -> u8 {
        1
    }
    let metadata = local_file(&directory, Path::new("metadata.json"))?;
    let metadata: PageCount =
        serde_json::from_reader(BufReader::new(File::open(metadata)?).take(32 * 1024 * 1024))?;
    let sip = metadata.attempt.backend == "sip_fax";
    if sip && !names.contains("prepared/document.tiff") {
        return Err(invalid("SHA256SUMS is missing the SIP TIFF document"));
    }
    let attempt = &metadata.attempt;
    if !sip && (attempt.schema >= 3 || attempt.backend != "avm_remote_capi_t30") {
        return Err(invalid("unsupported archive backend"));
    }
    // Older bundles stored SFF alongside their rasters. Keep their original
    // manifest requirements while verifying new TIFF-only SIP archives.
    let legacy_sff = |resolution| matches!(resolution, Resolution::Standard | Resolution::Fine);
    let (report, primary_has_sff, fallbacks) = match attempt.schema {
        1 => {
            let tiff_only = sip
                && attempt.prepared_vertical_dpi == Some(Resolution::Superfine.lines_per_inch());
            let fallbacks = [
                (Resolution::Standard, attempt.standard_fallback_prepared),
                (Resolution::Fine, attempt.fine_fallback_prepared),
            ]
            .into_iter()
            .filter_map(|(r, present)| (sip && present).then_some(r))
            .collect();
            ("report.html", !tiff_only, fallbacks)
        }
        2 | 3 => {
            let primary = attempt
                .prepared_resolution
                .ok_or_else(|| invalid("missing prepared resolution"))?;
            (
                "report.pdf",
                attempt.schema == 2 && legacy_sff(primary),
                attempt.fallback_resolutions.clone(),
            )
        }
        _ => return Err(invalid("unsupported archive schema")),
    };
    if !names.contains(report) {
        return Err(invalid("SHA256SUMS is missing the report"));
    }
    if primary_has_sff && !names.contains("prepared/document.sff") {
        return Err(invalid("SHA256SUMS is missing the SFF document"));
    }
    let mut fallback_directories = std::collections::BTreeSet::new();
    for resolution in fallbacks {
        let directory = fallback_directory(resolution);
        if !names.contains(&format!("{directory}/document.tiff"))
            || (attempt.schema < 3
                && legacy_sff(resolution)
                && !names.contains(&format!("{directory}/document.sff")))
            || !fallback_directories.insert(directory)
        {
            return Err(invalid(
                "SHA256SUMS has an invalid fallback document record",
            ));
        }
    }
    if metadata.expected_pages == 0 {
        return Err(invalid("archive metadata contains no prepared pages"));
    }
    for number in 1..=metadata.expected_pages {
        for file in [
            format!("prepared/page-{number:05}.pbm"),
            format!("report-pages/page-{number:05}.bmp"),
        ] {
            if !names.contains(&file) {
                return Err(invalid("SHA256SUMS is missing a page image"));
            }
        }
        for directory in &fallback_directories {
            if !names.contains(&format!("{directory}/page-{number:05}.pbm")) {
                return Err(invalid("SHA256SUMS is missing a fallback page image"));
            }
        }
    }
    Ok(names.len())
}

fn local_file(directory: &Path, relative: &Path) -> io::Result<PathBuf> {
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid(
            "archive path must be relative and stay within the archive",
        ));
    }
    let file = directory.join(relative).canonicalize()?;
    if !file.starts_with(directory) || !file.is_file() {
        return Err(invalid("archive entry does not resolve to a local file"));
    }
    Ok(file)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut file = BufWriter::new(File::create_new(path)?);
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.flush()
}

fn file_sha256(path: &Path) -> io::Result<String> {
    let mut input = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 32768];
    loop {
        let size = input.read(&mut buffer)?;
        if size == 0 {
            return Ok(crate::hex(&digest.finalize()));
        }
        digest.update(&buffer[..size]);
    }
}

fn unix_seconds() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(io::Error::other)
}

mod pdf;

fn write_report(
    output: &mut impl Write,
    summary: &Summary<'_>,
    prepared: &PreparedRaster,
    root: &Path,
    style: &ReportStyle,
    date_time: crate::datetime::DateTimeStyle,
) -> io::Result<()> {
    let lang = style.language;
    let mut fields = Vec::new();
    let mut field = |name: &str, value: &str| -> io::Result<()> {
        let display = match name {
            "Requested fax quality"
            | "Configured fax route"
            | "Established fax media"
            | "Fine resolution in the latest receiver DIS"
            | "R8 superfine in the latest receiver DIS"
            | "JPEG mode advertised by the receiver"
            | "Receiver advertised ECM"
            | "Raster commanded in T.30 DCS"
            | "Raster accepted in T.30 CFR"
            | "ECM agreed in T.30 CFR"
            | "Resolution negotiation" => report_text(lang, value),
            _ => value,
        };
        fields.push((report_text(lang, name).to_owned(), display.to_owned()));
        Ok(())
    };
    field("Destination", &summary.attempt.destination)?;
    field("Source document", &summary.attempt.source_filename)?;
    field("Prepared pages", &summary.expected_pages.to_string())?;
    field(
        "Started (local clock)",
        &display_timestamp(date_time, summary.attempt.prepared_at_unix_seconds),
    )?;
    field(
        "Finished (local clock)",
        &display_timestamp(date_time, summary.finished_at_unix_seconds),
    )?;
    field("OpenFax version", summary.attempt.openfax_version)?;
    field(
        "Source PDF SHA-256",
        &file_sha256(&root.join("source.pdf"))?,
    )?;
    field(
        "Protocol log SHA-256",
        &file_sha256(&root.join("protocol.jsonl"))?,
    )?;
    if let Some(page) = summary.pages.first() {
        let directory = Path::new(&page.raster)
            .parent()
            .expect("prepared raster parent");
        field(
            "Selected modem input SHA-256",
            &file_sha256(&root.join(directory).join("document.tiff"))?,
        )?;
    }
    field("Requested fax quality", &summary.attempt.requested_quality)?;
    field(
        "Highest prepared fax resolution",
        summary.attempt.prepared_resolution.label(),
    )?;
    field("SIP registrar", &summary.attempt.router.to_string())?;
    field("Configured fax route", summary.attempt.sip_mode.name())?;
    if let Some(sip) = summary.sip {
        if let Some(media) = sip.established_media {
            field("Established fax media", media.name())?;
        }
        if let Some(code) = sip.invite_status {
            field("Final INVITE status", &code.to_string())?;
        }
        field(
            "Media packets sent / received",
            &format!(
                "{} / {}",
                sip.media_packets_sent, sip.media_packets_received
            ),
        )?;
        if let Some(stats) = &sip.t30 {
            if let Some(receiver) = stats.raster.receiver_dis {
                field(
                    "Fine resolution in the latest receiver DIS",
                    if receiver.fine { "Yes" } else { "No" },
                )?;
                field(
                    "R8 superfine in the latest receiver DIS",
                    if receiver.superfine { "Yes" } else { "No" },
                )?;
                field(
                    "JPEG mode advertised by the receiver",
                    match (receiver.jpeg, receiver.full_colour) {
                        (true, true) => "Full color",
                        (true, false) => "Grayscale",
                        (false, _) => "None",
                    },
                )?;
                let supported = Resolution::BEST_FIRST
                    .into_iter()
                    .filter(|r| receiver.supports(*r))
                    .map(Resolution::label)
                    .collect::<Vec<_>>()
                    .join(", ");
                field("Usable receiver-advertised grids", &supported)?;
                field(
                    "Receiver advertised ECM",
                    if receiver.ecm { "Yes" } else { "No" },
                )?;
                if receiver.t43 {
                    field("Lossless color/grayscale mode advertised", "T.43")?;
                }
            }
            if let Some(resolution) = stats.raster.selected_fallback() {
                field("Prepared raster selected for the modem", resolution.label())?;
            }
            if let Some(mode) = stats.raster.last_dcs {
                field("Raster commanded in T.30 DCS", mode.label())?;
            }
            if let Some(mode) = stats.raster.accepted_by_cfr {
                field("Raster accepted in T.30 CFR", mode.label())?;
            }
            if let Some(code) = stats.completion_code {
                field("T.30 completion code", &code.to_string())?;
            }
            if let Some(message) = &stats.completion_message {
                field("Modem completion status", message)?;
            }
            if let Some(ident) = &stats.remote_station_id {
                field("Remote station ID reported by peer", ident)?;
            }
            if let Some(pages) = stats.pages_sent {
                field("Pages reported by the fax modem", &pages.to_string())?;
            }
            if let Some(rate) = stats.bit_rate {
                field("Fax bit rate", &format!("{rate} bit/s"))?;
            }
            field(
                "ECM agreed in T.30 CFR",
                match stats.raster.accepted_ecm {
                    Some(true) => "Yes",
                    Some(false) => "No",
                    None => "Unknown",
                },
            )?;
            if stats.raster.accepted_t6 == Some(true) {
                field("Fax image coding", "T.6 MMR")?;
            }
            if stats.raster.accepted_ecm == Some(true) {
                field(
                    "ECM partial-page requests observed",
                    &stats.raster.ecm_partial_page_requests.to_string(),
                )?;
                if let Some(retries) = stats.ecm_retries {
                    field("ECM retries reported by modem", &retries.to_string())?;
                }
            }
            if stats.raster.unsupported_resolution {
                field(
                    "Resolution negotiation",
                    "Receiver did not advertise a usable prepared resolution",
                )?;
            }
        }
    }
    if let Some(error) = &summary.error {
        field("Transmission error", error)?;
    }
    if let Some(error) = &summary.release_error {
        field("Release error", error)?;
    }
    if summary.omitted_protocol_events > 0 {
        field(
            "Protocol events omitted after log limit",
            &summary.omitted_protocol_events.to_string(),
        )?;
    }
    let note = "Confirmed delivery uses the remote T.30 exchange and a matching completed page count. Page-level submission may be unknown when the exchange is interrupted.";
    let pages = prepared
        .pages()
        .iter()
        .zip(&summary.pages)
        .map(|(page, record)| {
            let state = match record.submission {
                "confirmed_by_t30" => "Confirmed by T.30",
                "submission_unknown" => "Submission unknown",
                _ => "Prepared only",
            };
            (
                page,
                format!(
                    "{} {} {} {} - {}",
                    lang.text("Page", "Seite"),
                    record.number,
                    lang.text("of", "von"),
                    summary.expected_pages,
                    report_text(lang, state)
                ),
            )
        });
    let outcome = match summary.delivery {
        Outcome::Confirmed => "Confirmed by fax protocol",
        Outcome::Partial => "Partial",
        Outcome::Unconfirmed => "Unconfirmed",
        Outcome::Failed => "Failed",
    };
    pdf::write(
        output,
        &summary.attempt.id,
        &fields,
        report_text(lang, note),
        (report_text(lang, outcome), summary.delivery),
        style,
        pages,
    )
}

fn display_timestamp(style: crate::datetime::DateTimeStyle, seconds: u64) -> String {
    style
        .format(seconds)
        .map(|time| time.timestamp())
        .unwrap_or_else(|_| format!("{seconds} (Unix UTC)"))
}

fn report_text(lang: Language, text: &str) -> &str {
    if lang == Language::English {
        return text;
    }
    match text {
        "OpenFax version" => "OpenFax-Version",
        "Source document" => "Quelldokument",
        "Destination" => "Zielrufnummer",
        "Source PDF SHA-256" => "SHA-256 des Quelldokuments",
        "Protocol log SHA-256" => "SHA-256 des Protokolls",
        "Selected modem input SHA-256" => "SHA-256 der ausgewählten Faxdatei",
        "Requested fax quality" => "Angeforderte Faxqualität",
        "Highest prepared fax resolution" => "Höchste vorbereitete Auflösung",
        "Automatic" => "Automatisch",
        "Automatic (G.711 or T.38)" => "Automatisch (G.711 oder T.38)",
        "T.38 UDPTL (audio-first)" => "T.38 UDPTL (zuerst Audio)",
        "Standard monochrome" => "Standard, Schwarzweiß",
        "Fine monochrome" => "Fein, Schwarzweiß",
        "R8 superfine monochrome" => "R8 Superfein, Schwarzweiß",
        "R16 monochrome" => "R16, Schwarzweiß",
        "Configured fax route" => "Konfigurierter Übertragungsweg",
        "Established fax media" => "Verwendeter Übertragungsweg",
        "Started (local clock)" => "Beginn (lokale Systemuhr)",
        "Finished (local clock)" => "Ende (lokale Systemuhr)",
        "Confirmed by fax protocol" => "Durch Faxprotokoll bestätigt",
        "Partial" => "Teilweise übertragen",
        "Unconfirmed" => "Übertragung unbestätigt",
        "Failed" => "Übertragung fehlgeschlagen",
        "Prepared pages" => "Vorbereitete Seiten",
        "Final INVITE status" => "Abschließender SIP-INVITE-Status",
        "Media packets sent / received" => "Medienpakete gesendet / empfangen",
        "Fine resolution in the latest receiver DIS" => "Feinauflösung im letzten Empfänger-DIS",
        "R8 superfine in the latest receiver DIS" => "R8 Superfein im letzten Empfänger-DIS",
        "JPEG mode advertised by the receiver" => "JPEG-Modus laut Empfänger",
        "Usable receiver-advertised grids" => "Nutzbare Auflösungen laut Empfänger",
        "Receiver advertised ECM" => "Empfänger meldet ECM",
        "Lossless color/grayscale mode advertised" => "Verlustfreier Farb-/Graustufenmodus gemeldet",
        "Prepared raster selected for the modem" => "Für das Modem ausgewählte Auflösung",
        "Raster commanded in T.30 DCS" => "Angeforderte Auflösung im T.30-DCS",
        "Raster accepted in T.30 CFR" => "Bestätigte Auflösung im T.30-CFR",
        "T.30 completion code" => "T.30-Abschlusscode",
        "Modem completion status" => "Abschlussstatus des Modems",
        "Remote station ID reported by peer" => "Von der Gegenstelle gemeldete Kennung",
        "Pages reported by the fax modem" => "Vom Faxmodem gemeldete Seiten",
        "Fax bit rate" => "Fax-Datenrate",
        "ECM agreed in T.30 CFR" => "ECM im T.30-CFR bestätigt",
        "Fax image coding" => "Fax-Bildkodierung",
        "ECM partial-page requests observed" => "Erfasste ECM-Teilseitenanforderungen",
        "ECM retries reported by modem" => "Vom Modem gemeldete ECM-Wiederholungen",
        "Resolution negotiation" => "Aushandlung der Auflösung",
        "Receiver did not advertise a usable prepared resolution" => "Die Gegenstelle meldete keine nutzbare vorbereitete Auflösung",
        "Transmission error" => "Übertragungsfehler",
        "Release error" => "Fehler beim Verbindungsabbau",
        "Protocol events omitted after log limit" => "Wegen Protokolllimit ausgelassene Ereignisse",
        "Confirmed delivery uses the remote T.30 exchange and a matching completed page count. Page-level submission may be unknown when the exchange is interrupted." =>
            "Die Bestätigung beruht auf dem T.30-Austausch mit der Gegenstelle und der passenden Anzahl abgeschlossener Seiten. Bei einer Unterbrechung kann der Status einzelner Seiten unbekannt sein.",
        "Confirmed by T.30" => "Durch T.30 bestätigt",
        "Submission unknown" => "Übertragungsstatus unbekannt",
        "Prepared only" => "Nur vorbereitet",
        "Yes" => "Ja",
        "No" => "Nein",
        "Unknown" => "Unbekannt",
        "Unavailable" => "Nicht verfügbar",
        "Full color" => "Vollfarbe",
        "Grayscale" => "Graustufen",
        "None" => "Keiner",
        _ => text,
    }
}

#[cfg(test)]
mod time_tests {
    use super::display_timestamp;

    #[test]
    fn report_times_are_utc_and_preserve_leap_days() {
        let utc_display = |seconds| display_timestamp(Default::default(), seconds);
        assert_eq!(utc_display(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_display(951_827_696), "2000-02-29 12:34:56 UTC");
        assert_eq!(utc_display(u64::MAX), format!("{} (Unix UTC)", u64::MAX));
    }
}
