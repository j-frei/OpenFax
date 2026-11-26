use std::io::Write;
use std::process::Command;
use std::{env, fs};

fn two_page_pdf() -> Vec<u8> {
    pdf_fixture(
        ["0 0 210 297", "0 0 297 210"],
        ["20 30 70 80 re f\n", "140 48 90 25 re f\n"],
    )
}

fn pdf_fixture(boxes: [&str; 2], contents: [&str; 2]) -> Vec<u8> {
    pdf_fixture_with_page_settings(boxes, contents, ["", ""])
}

fn pdf_fixture_with_page_settings(
    boxes: [&str; 2],
    contents: [&str; 2],
    settings: [&str; 2],
) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
    ];
    objects.extend(boxes.into_iter().enumerate().map(|(index, media_box)| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] {} /Resources << /Font << /F1 7 0 R >> >> /Contents {} 0 R >>",
            settings[index],
            index + 5
        )
    }));
    objects.extend(contents.map(|content| {
        format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        )
    }));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for object in objects {
        let number = offsets.len();
        offsets.push(pdf.len());
        writeln!(pdf, "{number} 0 obj\n{object}\nendobj").unwrap();
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 {}\n0000000000 65535 f ", offsets.len()).unwrap();
    for offset in &offsets[1..] {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        offsets.len()
    )
    .unwrap();
    pdf
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006"]
fn compares_standard_and_fine_resolution_on_both_media_paths() {
    let directory = tempfile::tempdir().unwrap();
    let pdf = directory.path().join("image quality.pdf");
    let mut details = "BT /F1 6 Tf 72 370 Td (Small text 0123456789) Tj ET\n".to_string();
    for row in 0..10 {
        let y = 320.0 + f64::from(row) * 0.5;
        details.push_str(&format!("0.2 w 72 {y} m 200 {y} l S\n"));
    }
    let mut gray = String::new();
    for step in 0..10 {
        let x = 72 + step * 24;
        let shade = f64::from(step) / 10.0;
        gray.push_str(&format!("{shade} g {x} 300 24 72 re f\n"));
    }
    fs::write(&pdf, pdf_fixture(["0 0 595 842"; 2], [&details, &gray])).unwrap();
    let library = media_check_engine();
    let mut page_heights = Vec::new();
    for (name, options) in [("standard", &[][..]), ("fine", &["--fine"][..])] {
        let output = directory.path().join(name);
        let preparation = Command::new(env!("CARGO_BIN_EXE_OpenFax"))
            .arg("prepare")
            .arg(&pdf)
            .arg(&output)
            .args(options)
            .output()
            .unwrap();
        assert!(preparation.status.success(), "{preparation:?}");
        let preview = fs::read(output.join("page-00001.pbm")).unwrap();
        let mut parts = preview.splitn(3, |byte| *byte == b'\n');
        assert_eq!(parts.next().unwrap(), b"P4");
        let header = parts.next().unwrap();
        let raster = parts.next().unwrap();
        let height = std::str::from_utf8(header)
            .unwrap()
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse::<usize>()
            .unwrap();
        page_heights.push(height);
        // Count separated black runs through the middle of the test rules.
        let first_row = (842 - 330) * height / 842;
        let last_row = (842 - 316) * height / 842;
        let x = 150 * 1728 / 595;
        let rules = (first_row..last_row)
            .map(|row| raster[row * 216 + x / 8] & (0x80 >> (x % 8)) != 0)
            .scan(false, |previous, ink| {
                let new_rule = ink && !*previous;
                *previous = ink;
                Some(new_rule)
            })
            .filter(|new_rule| *new_rule)
            .count();

        let loopback = Command::new(env!("CARGO_BIN_EXE_OpenFax"))
            .arg("media-check")
            .arg(&library)
            .arg(&pdf)
            .args(options)
            .output()
            .unwrap();
        assert!(loopback.status.success(), "{loopback:?}");
        let response = String::from_utf8(loopback.stdout).unwrap();
        assert!(
            response.contains("G.711 PCMA: caller T.30 0, receiver T.30 0, 2/2 pages")
                && response.contains("T.38 IFP: caller T.30 0, receiver T.30 0, 2/2 pages"),
            "{response}"
        );
        assert_eq!(
            response
                .matches(&format!("received rows [{height}, {height}]"))
                .count(),
            2,
            "{response}"
        );
        println!(
            "{name}, {height} raster rows per page, {rules} distinct horizontal rules\n{response}"
        );
    }
    assert!(page_heights[0].abs_diff(page_heights[1] / 2) <= 1);
}

#[test]
fn prepares_two_pdf_pages_and_preserves_an_existing_bundle() {
    let directory = tempfile::tempdir().unwrap();
    let pdf = directory.path().join("two pages ä.pdf");
    let output = directory.path().join("wire pages");
    fs::write(&pdf, two_page_pdf()).unwrap();

    let run = || {
        Command::new(env!("CARGO_BIN_EXE_OpenFax"))
            .arg("prepare")
            .env_remove("PATH")
            .arg(&pdf)
            .arg(&output)
            .output()
            .unwrap()
    };
    let prepared = run();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let tiff = fs::read(output.join("document.tiff")).unwrap();
    assert_eq!(&tiff[..4], b"II\x2a\0");
    let read_u16 = |offset| u16::from_le_bytes(tiff[offset..offset + 2].try_into().unwrap());
    let read_u32 = |offset| u32::from_le_bytes(tiff[offset..offset + 4].try_into().unwrap());
    let mut ifd = read_u32(4) as usize;
    let portrait = fs::read(output.join("page-00001.pbm")).unwrap();
    let landscape = fs::read(output.join("page-00002.pbm")).unwrap();
    assert!(portrait.starts_with(b"P4\n1728 ") && landscape.starts_with(b"P4\n1728 "));
    assert!(portrait.len() > landscape.len());
    for pbm in [portrait, landscape] {
        let pixels = pbm.splitn(3, |&byte| byte == b'\n').nth(2).unwrap();
        assert!(pixels[..1728 / 8].iter().all(|&byte| byte == 0));
        assert!(pixels.iter().any(|&byte| byte != 0));
        let entries = usize::from(read_u16(ifd));
        let tag_value = |tag| {
            (0..entries)
                .map(|entry| ifd + 2 + 12 * entry)
                .find(|&entry| read_u16(entry) == tag)
                .map(|entry| read_u32(entry + 8) as usize)
                .unwrap()
        };
        let strip = tag_value(273);
        let length = tag_value(279);
        assert_eq!(&tiff[strip..strip + length], pixels);
        ifd = read_u32(ifd + 2 + 12 * entries) as usize;
    }
    assert_eq!(ifd, 0);
    assert_eq!(fs::read_dir(&output).unwrap().count(), 3);

    assert!(!run().status.success());
    assert_eq!(fs::read(output.join("document.tiff")).unwrap(), tiff);
}

#[test]
fn renders_crop_box_and_rotation_across_bands() {
    use openfax::document::{prepare_pdf_raster, Resolution};

    let directory = tempfile::tempdir().unwrap();
    let pdf = directory.path().join("crop and rotation.pdf");
    // The first page's black crop must cover the whole normalized page,
    // including the boundary between Hayro's rendering bands.
    let contents = ["20 40 210 297 re f\n", "20 40 210 297 re f\n"];
    let settings = [
        "/CropBox [20 40 230 337]",
        "/CropBox [20 40 230 337] /Rotate 90",
    ];
    fs::write(
        &pdf,
        pdf_fixture_with_page_settings(["0 0 250 360"; 2], contents, settings),
    )
    .unwrap();
    let prepared = prepare_pdf_raster(&pdf, Resolution::Fine).unwrap();
    let [portrait, landscape] = prepared.pages() else {
        panic!("expected two pages")
    };
    assert!(portrait.lines() > landscape.lines());
    for page in [portrait, landscape] {
        let pixels = page.bilevel_pixels();
        let stride = page.width() / 8;
        assert!(pixels
            .chunks_exact(stride)
            .all(|row| row[stride / 2] == 0xff));
    }
}

#[test]
fn archives_an_interrupted_sip_submission_with_images_and_checksums() {
    use openfax::{
        archive::PendingArchive,
        media::Mode,
        sip::{SipEvent, SipFaxResult},
        Outcome,
    };
    use sha2::{Digest, Sha256};
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("invoice & payment.pdf");
    let source = two_page_pdf();
    fs::write(&input, &source).unwrap();
    let archive = PendingArchive::prepare_sip(
        directory.path(),
        &input,
        "127.0.0.1:5060".parse().unwrap(),
        Mode::G711,
        "12345",
    )
    .unwrap();
    assert!(archive.directory().join("attempt.json").is_file());
    assert!(!archive.directory().join("SHA256SUMS").exists());
    let result = archive
        .finish_sip(Ok(SipFaxResult {
            mode: Mode::G711,
            delivery: Outcome::Unconfirmed,
            invite_status: Some(200),
            established_media: Some(Mode::G711),
            remote_cleared: true,
            t30: None,
            media_packets_sent: 20,
            media_packets_received: 10,
            protocol: vec![SipEvent {
                elapsed_ms: 42,
                direction: "in",
                method: "BYE",
                status: None,
                detail: None,
            }],
            omitted_protocol_events: 0,
            error: None,
            cleanup_errors: Vec::new(),
        }))
        .unwrap();
    let directory = &result.directory;
    assert_eq!(fs::read(directory.join("source.pdf")).unwrap(), source);
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("metadata.json")).unwrap()).unwrap();
    assert_eq!(metadata["delivery"], "unconfirmed");
    assert_eq!(metadata["attempt"]["schema"], 3);
    assert_eq!(metadata["pages"][0]["submission"], "submission_unknown");
    assert_eq!(metadata["pages"][1]["submission"], "submission_unknown");
    assert_eq!(metadata["sip"]["invite_status"], 200);
    let event: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("protocol.jsonl")).unwrap()).unwrap();
    assert_eq!(event["method"], "BYE");
    let report = fs::read(directory.join("report.pdf")).unwrap();
    assert!(report.starts_with(b"%PDF-1.4"));
    let report_text = String::from_utf8_lossy(&report);
    assert!(report_text.contains("invoice & payment.pdf"));
    assert!(report_text.contains("OpenFax transmission report"));
    assert!(report_text.contains("Page 2 of 2 - Submission unknown"));
    let mut embedded = report_images(&report);
    assert_eq!(embedded.len(), 2);
    for page in 1..=2 {
        let bmp = format!("report-pages/page-{page:05}.bmp");
        let file = fs::read(directory.join(&bmp)).unwrap();
        assert_eq!(embedded.remove(0), file[62..]);
        assert_eq!(&file[..2], b"BM");
        let pbm = fs::read(directory.join(format!("prepared/page-{page:05}.pbm"))).unwrap();
        let begin = pbm
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .nth(1)
            .unwrap()
            .0
            + 1;
        assert_eq!(&file[62..], &pbm[begin..]);
    }
    let checksums = fs::read_to_string(directory.join("SHA256SUMS")).unwrap();
    assert_eq!(checksums.lines().count(), 10);
    for line in checksums.lines() {
        let (expected, name) = line.split_once("  ").unwrap();
        let actual: String = Sha256::digest(fs::read(directory.join(name)).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(expected, actual);
    }
    assert_eq!(openfax::archive::verify(directory).unwrap(), 10);
    fs::write(directory.join("source.pdf"), b"changed").unwrap();
    let error = openfax::archive::verify(directory).unwrap_err();
    assert!(error
        .to_string()
        .contains("SHA-256 mismatch for source.pdf"));
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006"]
fn transfers_two_pages_through_g711_and_t38_loopbacks() {
    let directory = tempfile::tempdir().unwrap();
    let pdf = directory.path().join("loopback.pdf");
    fs::write(&pdf, two_page_pdf()).unwrap();
    let library = media_check_engine();
    let run = Command::new(env!("CARGO_BIN_EXE_OpenFax"))
        .arg("media-check")
        .arg(library)
        .arg(pdf)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let response = String::from_utf8(run.stdout).unwrap();
    assert!(
        response.contains("G.711 PCMA: caller T.30 0, receiver T.30 0, 2/2 pages"),
        "{response}"
    );
    assert!(
        response.contains("T.38 IFP: caller T.30 0, receiver T.30 0, 2/2 pages"),
        "{response}"
    );
}

#[test]
fn archives_sip_media_without_serializing_credentials() {
    use openfax::{
        archive::PendingArchive,
        document::{Resolution, ResolutionPreference},
        media::{Mode, RasterMode, RasterNegotiation, T30Status},
        sip::{SipEvent, SipFaxResult},
        Outcome,
    };
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("SIP test.pdf");
    fs::write(&input, two_page_pdf()).unwrap();
    let archive = PendingArchive::prepare_sip_with_preference(
        directory.path(),
        &input,
        "127.0.0.1:5060".parse().unwrap(),
        Mode::T38,
        "12345",
        ResolutionPreference::Prefer(Resolution::Superfine),
    )
    .unwrap();
    assert!(archive.directory().join("prepared/document.tiff").is_file());
    let result = archive
        .finish_sip(Ok(SipFaxResult {
            mode: Mode::T38,
            delivery: Outcome::Confirmed,
            invite_status: Some(200),
            established_media: Some(Mode::T38),
            remote_cleared: true,
            t30: Some(T30Status {
                completion_code: Some(0),
                completion_message: Some("OK".into()),
                remote_station_id: Some("TEST STATION".into()),
                pages_sent: Some(2),
                bit_rate: Some(14400),
                ecm: true,
                ecm_retries: Some(0),
                raster: RasterNegotiation {
                    last_dcs: Some(RasterMode::Fine),
                    accepted_by_cfr: Some(RasterMode::Fine),
                    accepted_ecm: Some(true),
                    fallback_resolution: Some(Resolution::Fine),
                    ..RasterNegotiation::default()
                },
            }),
            media_packets_sent: 100,
            media_packets_received: 50,
            protocol: vec![SipEvent {
                elapsed_ms: 42,
                direction: "in",
                method: "INVITE",
                status: Some(200),
                detail: None,
            }],
            omitted_protocol_events: 0,
            error: None,
            cleanup_errors: Vec::new(),
        }))
        .unwrap();
    let metadata = fs::read_to_string(result.directory.join("metadata.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&metadata).unwrap();
    assert_eq!(parsed["attempt"]["prepared_vertical_dpi"], 391);
    assert_eq!(
        parsed["attempt"]["fallback_resolutions"],
        serde_json::json!(["fine", "standard"])
    );
    assert_eq!(parsed["pages"][0]["raster"], "prepared-fine/page-00001.pbm");
    assert_eq!(
        parsed["attempt"]["id"],
        result.directory.file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(
        parsed["attempt"]["openfax_version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(metadata.contains("confirmed_by_t30"));
    assert!(!metadata.contains("Authorization") && !metadata.contains("password"));
    let log = fs::read_to_string(result.directory.join("protocol.jsonl")).unwrap();
    assert!(log.contains("INVITE") && !log.contains("Authorization"));
    let report_bytes = fs::read(result.report_path()).unwrap();
    let report = String::from_utf8_lossy(&report_bytes);
    assert!(report.contains("T.30 completion code"));
    assert!(report.contains("TEST STATION"));
    assert!(report.contains("ECM agreed in T.30 CFR"));
    assert!(report.contains("203 x 391 dpi"));
    assert!(report.contains("203 x 196 dpi"));
    assert!(report.contains("Raster accepted in T.30 CFR"));
    assert!(report.contains("Confirmed by fax protocol"));
    assert!(report.contains("Confirmed by T.30"));
    let pbm = fs::read(result.directory.join("prepared-fine/page-00001.pbm")).unwrap();
    let bmp = fs::read(result.directory.join("report-pages/page-00001.bmp")).unwrap();
    assert_eq!(
        &bmp[62..],
        pbm.splitn(3, |byte| *byte == b'\n').nth(2).unwrap()
    );
    assert_eq!(openfax::archive::verify(&result.directory).unwrap(), 16);
}

#[test]
fn archives_superfine_sip_with_a_tiff() {
    use openfax::{archive::PendingArchive, document::Resolution, media::Mode};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("superfine.pdf");
    fs::write(&source, two_page_pdf()).unwrap();
    let archive = PendingArchive::prepare_sip_with_resolution(
        directory.path(),
        &source,
        "127.0.0.1:5060".parse().unwrap(),
        Mode::T38Switch,
        "12345",
        Resolution::Superfine,
    )
    .unwrap();
    assert_eq!(archive.prepared_raster().pages().len(), 2);
    let result = archive
        .finish_sip(Err(std::io::Error::other("synthetic setup error")))
        .unwrap();
    assert!(!result.directory.join("prepared/document.sff").exists());
    let tiff = fs::read(result.directory.join("prepared/document.tiff")).unwrap();
    // The writer places the TIFF resolution rationals immediately after IFD 1.
    let ifd = u32::from_le_bytes(tiff[4..8].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(tiff[ifd..ifd + 2].try_into().unwrap()) as usize;
    let y_resolution = ifd + 2 + count * 12 + 4 + 8;
    assert_eq!(
        &tiff[y_resolution..y_resolution + 8],
        &[135, 1, 0, 0, 1, 0, 0, 0]
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(result.directory.join("metadata.json")).unwrap()).unwrap();
    assert_eq!(metadata["attempt"]["prepared_vertical_dpi"], 391);
    assert!(metadata.get("sff_bytes").is_none());
    let bytes = fs::read(result.report_path()).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("203 x 391 dpi"));
    assert_eq!(openfax::archive::verify(&result.directory).unwrap(), 10);
    let manifest = result.directory.join("SHA256SUMS");
    let checksums = fs::read_to_string(&manifest).unwrap();
    fs::write(
        manifest,
        checksums
            .split_inclusive('\n')
            .filter(|line| !line.ends_with("  prepared/document.tiff\n"))
            .collect::<String>(),
    )
    .unwrap();
    let error = openfax::archive::verify(&result.directory).unwrap_err();
    assert!(error.to_string().contains("missing the SIP TIFF document"));
}

#[test]
fn german_report_preserves_branding_and_its_embedded_pages() {
    use openfax::archive::{Language, PendingArchive, ReportStyle};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("test.pdf");
    fs::write(&source, two_page_pdf()).unwrap();
    let result = PendingArchive::prepare_sip(
        directory.path(),
        &source,
        "127.0.0.1:5060".parse().unwrap(),
        openfax::media::Mode::G711,
        "12345",
    )
    .unwrap()
    .with_report_style(ReportStyle {
        language: Language::German,
        header: "Müller (Empfang)".into(),
        footer: "Vertraulich".into(),
    })
    .finish_sip(Err(std::io::Error::other("Registrar offline")))
    .unwrap();
    let report = fs::read(result.report_path()).unwrap();
    let text = String::from_utf8_lossy(&report);
    assert!(text.contains("OpenFax-Sendebericht"));
    assert!(text.contains(r"M\374ller \(Empfang\)"));
    assert!(text.contains(r"\334bertragung fehlgeschlagen"));
    assert!(text.contains("Seite 2 von 2 - Nur vorbereitet"));
    assert!(text.matches("Vertraulich").count() >= 3);
    assert_eq!(report_images(&report).len(), 2);
    assert!(openfax::archive::verify(&result.directory).is_ok());
}

#[test]
fn verifies_legacy_manifests_with_their_original_required_files() {
    use sha2::{Digest, Sha256};
    let directory = tempfile::tempdir().unwrap();
    for (name, attempt, extra_files) in [
        (
            "legacy-html",
            serde_json::json!({"backend": "avm_remote_capi_t30"}),
            &["report.html", "prepared/document.sff"][..],
        ),
        (
            "previous-sip",
            serde_json::json!({
                "schema": 2,
                "backend": "sip_fax",
                "prepared_resolution": "superfine",
                "fallback_resolutions": ["fine"]
            }),
            &[
                "report.pdf",
                "prepared/document.tiff",
                "prepared-fine/document.tiff",
                "prepared-fine/document.sff",
                "prepared-fine/page-00001.pbm",
            ][..],
        ),
    ] {
        let archive = directory.path().join(name);
        let files = [
            "source.pdf",
            "attempt.json",
            "metadata.json",
            "protocol.jsonl",
            "prepared/page-00001.pbm",
            "report-pages/page-00001.bmp",
        ]
        .into_iter()
        .chain(extra_files.iter().copied());
        let mut manifest = String::new();
        let mut incomplete_manifest = String::new();
        for name in files {
            let path = archive.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let contents = if name == "metadata.json" {
                serde_json::to_vec(&serde_json::json!({
                    "expected_pages": 1,
                    "attempt": attempt,
                }))
                .unwrap()
            } else {
                name.as_bytes().to_vec()
            };
            fs::write(path, &contents).unwrap();
            let digest: String = Sha256::digest(&contents)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let record = format!("{digest}  {name}\n");
            manifest.push_str(&record);
            if !name.ends_with("/document.sff") {
                incomplete_manifest.push_str(&record);
            }
        }
        let checksums = archive.join("SHA256SUMS");
        fs::write(&checksums, &manifest).unwrap();
        assert_eq!(
            openfax::archive::verify(&archive).unwrap(),
            manifest.lines().count()
        );
        fs::write(checksums, incomplete_manifest).unwrap();
        assert!(openfax::archive::verify(&archive).is_err());
    }
}

#[test]
fn oversized_source_is_rejected_before_creating_an_archive() {
    use openfax::{archive::PendingArchive, media::Mode};
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("large.pdf");
    fs::File::create(&input)
        .unwrap()
        .set_len(128 * 1024 * 1024 + 1)
        .unwrap();
    let archive_dir = directory.path().join("archive");
    let error = PendingArchive::prepare_sip(
        &archive_dir,
        &input,
        "127.0.0.1:5060".parse().unwrap(),
        Mode::G711,
        "12345",
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::FileTooLarge);
    assert!(!archive_dir.exists());
}

fn media_check_engine() -> std::ffi::OsString {
    match env::var_os("OPENFAX_SPANDSP_006") {
        Some(path) => path,
        #[cfg(feature = "static-spandsp")]
        None => "--linked".into(),
        #[cfg(not(feature = "static-spandsp"))]
        None => {
            panic!("enable static-spandsp or set OPENFAX_SPANDSP_006 to a trusted 0.0.6 shared library")
        }
    }
}

fn report_images(mut pdf: &[u8]) -> Vec<Vec<u8>> {
    use std::io::Read;
    let mut images = Vec::new();
    while let Some(offset) = pdf.windows(11).position(|w| w == b"<< /Length ") {
        pdf = &pdf[offset + 11..];
        let end = pdf.iter().position(|byte| *byte == b' ').unwrap();
        let size: usize = std::str::from_utf8(&pdf[..end]).unwrap().parse().unwrap();
        let stream = pdf.windows(8).position(|w| w == b"\nstream\n").unwrap();
        let dictionary = std::str::from_utf8(&pdf[end..stream]).unwrap();
        let body = stream + 8;
        if dictionary.contains("/Subtype /Image") {
            let mut pixels = Vec::new();
            flate2::read::ZlibDecoder::new(&pdf[body..body + size])
                .read_to_end(&mut pixels)
                .unwrap();
            images.push(pixels);
        }
        pdf = &pdf[body + size..];
    }
    images
}
