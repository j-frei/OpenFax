//! Offline end-to-end fax media validation with SpanDSP 0.0.6.

pub(crate) mod network;
mod rtp;
mod spandsp;
mod t30;
mod udptl;

use crate::document::{PreparedRaster, Resolution};
use serde::Serialize;
pub(crate) use spandsp::Library;
use spandsp::{AudioFax, Codec, PacketFax};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
pub use t30::{RasterMode, RasterNegotiation, ReceiverCapabilities};

const FRAME_SAMPLES: usize = 160;
const FRAMES_PER_SECOND: usize = 50;
const MAX_SECONDS: usize = 600;
const MAX_FRAMES: usize = FRAMES_PER_SECOND * MAX_SECONDS;

pub(crate) struct ResolutionFallbacks {
    pub(crate) primary: Resolution,
    pub(crate) alternatives: Vec<(Resolution, PathBuf)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Auto,
    G711,
    T38,
    T38Switch,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "Automatic (G.711 or T.38)",
            Self::G711 => "G.711 PCMA",
            Self::T38 => "T.38 UDPTL",
            Self::T38Switch => "T.38 UDPTL (audio-first)",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct T30Status {
    pub completion_code: Option<i32>,
    pub completion_message: Option<String>,
    pub remote_station_id: Option<String>,
    pub pages_sent: Option<u16>,
    pub bit_rate: Option<u32>,
    pub ecm: bool,
    pub ecm_retries: Option<u32>,
    pub raster: RasterNegotiation,
}

#[derive(Debug, Serialize)]
pub struct MediaCheck {
    pub g711_pcma: Loopback,
    pub t38_ifp: Loopback,
}

#[derive(Debug, Serialize)]
pub struct Loopback {
    pub caller_t30_code: i32,
    pub receiver_t30_code: i32,
    pub received_pages: usize,
    pub received_page_rows: Vec<u32>,
    pub received_page_widths: Vec<u32>,
    pub raster: RasterNegotiation,
    pub media_duration_ms: usize,
}

impl Loopback {
    pub fn passed(&self, expected_pages: usize) -> bool {
        self.caller_t30_code == 0
            && self.receiver_t30_code == 0
            && self.received_pages == expected_pages
    }
}

/// Pass a prepared raster between two local fax modem engines.
///
/// # Safety
///
/// The path must point to a trusted SpanDSP library with the 0.0.6 C ABI.
pub unsafe fn check_raster_loopback(
    library_path: &Path,
    document: &PreparedRaster,
) -> io::Result<MediaCheck> {
    // SAFETY: the caller supplies an ABI-compatible trusted library as documented.
    let library = unsafe { Library::load(library_path)? };
    check_with_engine(&library, document)
}

#[cfg(feature = "static-spandsp")]
pub fn check_linked_raster_loopback(document: &PreparedRaster) -> io::Result<MediaCheck> {
    check_with_engine(&Library::linked(), document)
}

fn check_with_engine(library: &Library, document: &PreparedRaster) -> io::Result<MediaCheck> {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("send.tiff");
    document.write_tiff(File::create_new(&source)?)?;
    let directory = directory.path();
    let audio_output = directory.join("g711.tiff");
    let packet_output = directory.join("t38.tiff");
    let g711_pcma = audio_loopback(library, &source, &audio_output)?;
    let t38_ifp = packet_loopback(library, &source, &packet_output)?;
    Ok(MediaCheck { g711_pcma, t38_ifp })
}

fn audio_loopback(library: &Library, source: &Path, output: &Path) -> io::Result<Loopback> {
    let mut caller = AudioFax::sender(library, source)?;
    let mut receiver = AudioFax::receiver(library, output)?;
    let mut codec = Codec::alaw(library)?;
    let mut from_caller = rtp::Sender::new()?;
    let mut from_receiver = rtp::Sender::new()?;
    for frames in 1..=MAX_FRAMES {
        let mut caller_pcm = [0; FRAME_SAMPLES];
        let mut receiver_pcm = [0; FRAME_SAMPLES];
        caller.transmit(&mut caller_pcm)?;
        receiver.transmit(&mut receiver_pcm)?;
        let packet = from_caller.packet(&codec.encode(&caller_pcm)?);
        receiver.receive(
            &mut codec.decode(rtp::pcma_payload(&packet).expect("generated RTP packet"))?,
        )?;
        let packet = from_receiver.packet(&codec.encode(&receiver_pcm)?);
        caller.receive(
            &mut codec.decode(rtp::pcma_payload(&packet).expect("generated RTP packet"))?,
        )?;
        if let (Some(caller_t30_code), Some(receiver_t30_code)) =
            (caller.result(), receiver.result())
        {
            let status = caller.status();
            let pages_sent = status.pages_sent;
            drop(receiver);
            let result = completed(
                caller_t30_code,
                receiver_t30_code,
                output,
                frames,
                status.raster,
            )?;
            if caller_t30_code == 0 && Some(result.received_pages) != pages_sent.map(usize::from) {
                return Err(io::Error::other(
                    "SpanDSP sender and receiver page counts differ",
                ));
            }
            return Ok(result);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "G.711 loopback exceeded 600 seconds of audio",
    ))
}

fn packet_loopback(library: &Library, source: &Path, output: &Path) -> io::Result<Loopback> {
    let mut caller = PacketFax::sender(library, source)?;
    let mut receiver = PacketFax::receiver(library, output)?;
    for frames in 1..=MAX_FRAMES {
        // Exercise loss recovery by dropping one primary datagram.
        caller.advance(FRAME_SAMPLES, |sequence, packet| {
            if sequence == 5 {
                Ok(())
            } else {
                receiver.receive(packet)
            }
        })?;
        receiver.advance(FRAME_SAMPLES, |_, packet| caller.receive(packet))?;
        if let (Some(caller_t30_code), Some(receiver_t30_code)) =
            (caller.result(), receiver.result())
        {
            let status = caller.status();
            let pages_sent = status.pages_sent;
            drop(receiver);
            let result = completed(
                caller_t30_code,
                receiver_t30_code,
                output,
                frames,
                status.raster,
            )?;
            if caller_t30_code == 0 && Some(result.received_pages) != pages_sent.map(usize::from) {
                return Err(io::Error::other(
                    "SpanDSP sender and receiver page counts differ",
                ));
            }
            return Ok(result);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "T.38 loopback exceeded 600 seconds of media",
    ))
}

fn completed(
    caller_t30_code: i32,
    receiver_t30_code: i32,
    path: &Path,
    frames: usize,
    raster: RasterNegotiation,
) -> io::Result<Loopback> {
    let (received_page_widths, received_page_rows) = match File::open(path) {
        Ok(file) => tiff_page_sizes(file)?.into_iter().unzip(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
        Err(error) => return Err(error),
    };
    Ok(Loopback {
        caller_t30_code,
        receiver_t30_code,
        received_pages: received_page_rows.len(),
        received_page_rows,
        received_page_widths,
        raster,
        media_duration_ms: frames * (1000 / FRAMES_PER_SECOND),
    })
}

#[cfg(test)]
pub(crate) fn tiff_page_rows(file: impl Read + Seek) -> io::Result<Vec<u32>> {
    Ok(tiff_page_sizes(file)?
        .into_iter()
        .map(|(_, height)| height)
        .collect())
}

fn tiff_page_sizes(mut file: impl Read + Seek) -> io::Result<Vec<(u32, u32)>> {
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let little = match &header[..4] {
        b"II\x2a\x00" => true,
        b"MM\x00\x2a" => false,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "received file is not a Baseline TIFF",
            ))
        }
    };
    let word = if little {
        u16::from_le_bytes
    } else {
        u16::from_be_bytes
    };
    let dword = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let mut next = dword(header[4..].try_into().unwrap());
    let mut rows = Vec::new();
    let mut directories = std::collections::BTreeSet::new();
    while next != 0 {
        if next < 8 || !directories.insert(next) || rows.len() == usize::from(u16::MAX) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid received TIFF page chain",
            ));
        }
        file.seek(SeekFrom::Start(u64::from(next)))?;
        let mut entries = [0; 2];
        file.read_exact(&mut entries)?;
        let mut width = None;
        let mut height = None;
        for _ in 0..word(entries) {
            let mut entry = [0; 12];
            file.read_exact(&mut entry)?;
            const IMAGE_LENGTH: u16 = 257; // Baseline TIFF 6.0 section 8.
            let value = match word(entry[2..4].try_into().unwrap()) {
                3 => Some(u32::from(word(entry[8..10].try_into().unwrap()))),
                4 => Some(dword(entry[8..12].try_into().unwrap())),
                _ => None,
            }
            .filter(|v| *v > 0);
            if dword(entry[4..8].try_into().unwrap()) == 1 {
                match word(entry[..2].try_into().unwrap()) {
                    256 => width = value,
                    IMAGE_LENGTH => height = value,
                    _ => {}
                }
            }
        }
        rows.push(width.zip(height).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid TIFF image dimensions")
        })?);
        let mut offset = [0; 4];
        file.read_exact(&mut offset)?;
        next = dword(offset);
    }
    Ok(rows)
}

#[cfg(test)]
pub(crate) fn test_library() -> Library {
    if let Some(path) = std::env::var_os("OPENFAX_SPANDSP_006") {
        // SAFETY: the test operator supplies a trusted 0.0.6 shared library.
        return unsafe { Library::load(Path::new(&path)) }.expect("load OPENFAX_SPANDSP_006");
    }
    #[cfg(feature = "static-spandsp")]
    {
        Library::linked()
    }
    #[cfg(not(feature = "static-spandsp"))]
    panic!("enable static-spandsp or set OPENFAX_SPANDSP_006 to a trusted 0.0.6 shared library");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "static-spandsp")]
    #[test]
    fn statically_linked_modem_transmits_on_both_media_paths() {
        let document = crate::document::test_two_page_document_at(Resolution::Standard);
        let result = check_linked_raster_loopback(&document).unwrap();
        assert!(result.g711_pcma.passed(2));
        assert!(result.t38_ifp.passed(2));
    }

    #[test]
    #[ignore = "requires static-spandsp or a trusted OPENFAX_SPANDSP_006 shared library"]
    fn t38_ecm_retransmits_after_losing_image_data_without_udptl_redundancy() {
        let library = test_library();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.tiff");
        let received = directory.path().join("received.tiff");
        let document = crate::document::test_two_page_document_at(Resolution::Dpi600);
        document
            .write_tiff(File::create_new(&source).unwrap())
            .unwrap();
        let mut caller = PacketFax::sender(&library, &source).unwrap();
        let mut receiver = PacketFax::receiver(&library, &received).unwrap();
        caller.disable_redundancy();
        let mut dropped = false;
        for _ in 0..MAX_FRAMES {
            let in_phase_c = caller.status().raster.accepted_ecm == Some(true);
            caller
                .advance(FRAME_SAMPLES, |_, packet| {
                    // After CFR, skip a single sizeable image-data datagram.
                    if in_phase_c && !dropped && packet.len() > 40 {
                        dropped = true;
                        Ok(())
                    } else {
                        receiver.receive(packet)
                    }
                })
                .unwrap();
            receiver
                .advance(FRAME_SAMPLES, |_, packet| caller.receive(packet))
                .unwrap();
            if let (Some(sender), Some(peer)) = (caller.result(), receiver.result()) {
                assert!(dropped);
                assert_eq!((sender, peer), (0, 0));
                assert!(caller.status().raster.ecm_partial_page_requests > 0);
                drop(receiver);
                assert_eq!(
                    tiff_page_rows(File::open(received).unwrap()).unwrap(),
                    document
                        .pages()
                        .iter()
                        .map(|p| p.lines() as u32)
                        .collect::<Vec<_>>()
                );
                return;
            }
        }
        panic!("fax did not complete after the dropped image datagram");
    }

    #[test]
    #[ignore = "requires static-spandsp or a trusted OPENFAX_SPANDSP_006 shared library"]
    fn advanced_bilevel_grids_send_two_pages_with_ecm() {
        let library = test_library();
        for (resolution, expected) in [
            (Resolution::Dpi300, RasterMode::Dpi300),
            (Resolution::R16, RasterMode::R16),
            (Resolution::Dpi300x600, RasterMode::Dpi300x600),
            (Resolution::Dpi400x800, RasterMode::Dpi400x800),
            (Resolution::Dpi600, RasterMode::Dpi600),
            (Resolution::Dpi600x1200, RasterMode::Dpi600x1200),
            (Resolution::Dpi1200, RasterMode::Dpi1200),
        ] {
            let document = crate::document::test_two_page_document_at(resolution);
            let check = check_with_engine(&library, &document).unwrap();
            for result in [check.g711_pcma, check.t38_ifp] {
                assert!(result.passed(2), "{resolution:?}: {result:?}");
                assert_eq!(
                    result.raster.accepted_by_cfr,
                    Some(expected),
                    "{resolution:?}"
                );
                assert_eq!(result.raster.accepted_ecm, Some(true), "{resolution:?}");
                assert_eq!(result.raster.accepted_t6, Some(true), "{resolution:?}");
                assert_eq!(
                    result.received_page_widths,
                    vec![resolution.width() as u32; 2],
                    "{resolution:?}"
                );
                assert_eq!(
                    result.received_page_rows,
                    document
                        .pages()
                        .iter()
                        .map(|p| p.lines() as u32)
                        .collect::<Vec<_>>(),
                    "{resolution:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires static-spandsp or a trusted OPENFAX_SPANDSP_006 shared library"]
    fn exact_higher_resolution_rejects_a_standard_only_receiver() {
        use crate::document::Resolution;
        let library = test_library();
        for resolution in Resolution::BEST_FIRST
            .into_iter()
            .filter(|r| *r != Resolution::Standard)
        {
            rejects_standard_only_receiver(&library, resolution);
        }
    }

    fn rejects_standard_only_receiver(library: &Library, resolution: crate::document::Resolution) {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.tiff");
        crate::document::test_two_page_document_at(resolution)
            .write_tiff(File::create_new(&source).unwrap())
            .unwrap();
        let mut caller = PacketFax::sender(library, &source).unwrap();
        caller
            .enable_resolution_fallbacks(&ResolutionFallbacks {
                primary: resolution,
                alternatives: vec![],
            })
            .unwrap();
        let mut receiver =
            PacketFax::receiver(library, &directory.path().join("received.tiff")).unwrap();
        receiver.limit_receiver_resolution(false);
        for _ in 0..MAX_FRAMES {
            caller
                .advance(FRAME_SAMPLES, |_, packet| receiver.receive(packet))
                .unwrap();
            receiver
                .advance(FRAME_SAMPLES, |_, packet| caller.receive(packet))
                .unwrap();
            if let Some(code) = caller.result() {
                let status = caller.status();
                assert_ne!(code, 0);
                assert_eq!(status.pages_sent, Some(0));
                assert!(!status.raster.receiver_dis.unwrap().fine);
                assert!(!status.raster.receiver_dis.unwrap().superfine);
                assert!(!status.raster.standard_fallback_selected);
                assert_eq!(status.raster.accepted_by_cfr, None);
                assert!(status.raster.unsupported_resolution);
                return;
            }
        }
        panic!("{resolution:?} caller did not finish");
    }

    #[test]
    #[ignore = "requires static-spandsp or a trusted OPENFAX_SPANDSP_006 shared library"]
    fn t30_distinguishes_early_hangup_from_final_disconnect() {
        let library = test_library();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.tiff");
        let output = directory.path().join("received.tiff");
        crate::document::test_two_page_document_at(Resolution::Standard)
            .write_tiff(File::create_new(&source).unwrap())
            .unwrap();

        let mut caller = PacketFax::sender(&library, &source).unwrap();
        caller.finish();
        assert!(caller.result().is_some_and(|code| code != 0));
        assert_eq!(caller.status().pages_sent, Some(0));

        let mut caller = PacketFax::sender(&library, &source).unwrap();
        let mut receiver = PacketFax::receiver(&library, &output).unwrap();
        for _ in 0..MAX_FRAMES {
            caller
                .advance(FRAME_SAMPLES, |_, packet| receiver.receive(packet))
                .unwrap();
            receiver
                .advance(FRAME_SAMPLES, |_, packet| caller.receive(packet))
                .unwrap();
            if caller.status().pages_sent == Some(2) {
                assert_eq!(caller.result(), None);
                caller.finish();
                assert_eq!(caller.result(), Some(0));
                assert_eq!(caller.status().pages_sent, Some(2));
                return;
            }
        }
        panic!("T.38 sender did not finish transmitting both pages");
    }
}
