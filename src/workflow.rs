//! Frontend-independent fax workflows and live progress.

use crate::archive::{ArchivedResult, PendingArchive, ReportStyle};
use crate::document::{PageImprint, Resolution, ResolutionPreference};
use crate::media::{Library, Mode, RasterMode, ResolutionFallbacks};
use crate::sip::{send_fax_with_engine, CallOptions};
use crate::Outcome;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{fmt, io};

/// Observations from one attempt, emitted synchronously on the calling thread.
///
/// Keep observers fast, for example by forwarding events to a UI worker queue.
/// Use the workflow's return value for the final archived result.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Progress {
    PreparingDocument,
    ArchiveReady(PathBuf),
    Connecting,
    Dialing,
    NegotiatingMedia,
    WaitingForT38,
    FaxTransport(Mode),
    Sending,
    /// Raster mode associated with the peer's T.30 confirmation to receive.
    FaxRasterAccepted(RasterMode),
    /// Lower grid selected from the receiver's DIS before sending any document data.
    FaxRasterFallback(Resolution),
    /// ECM bit from the DCS accepted by the receiver.
    FaxErrorCorrection(bool),
    /// Page count reported by the SIP fax modem during the call.
    ModemPages {
        sent: u16,
        total: u16,
    },
    ClosingConnection,
    SavingArchive,
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.is_requested() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Fax aborted by operator",
            ))
        } else {
            Ok(())
        }
    }
}

/// Per-attempt presentation and cancellation. Use a fresh cancellation handle for each send.
#[derive(Clone, Default)]
pub struct SendPresentation {
    pub report: ReportStyle,
    pub report_date_time: crate::datetime::DateTimeStyle,
    pub imprint: PageImprint,
    pub cancel: Cancellation,
}

impl From<ReportStyle> for SendPresentation {
    fn from(report: ReportStyle) -> Self {
        Self {
            report,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub enum SendError {
    Setup(io::Error),
    Archive {
        directory: PathBuf,
        delivery: Outcome,
        source: io::Error,
    },
}

impl fmt::Display for SendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(error) => write!(formatter, "Fax setup failed: {error}"),
            Self::Archive {
                directory,
                delivery,
                source,
            } => write!(
                formatter,
                "Could not finalize archive at {}. Fax outcome: {delivery:?}. {source}",
                directory.display()
            ),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Setup(error) | Self::Archive { source: error, .. } => Some(error),
        }
    }
}

impl From<io::Error> for SendError {
    fn from(error: io::Error) -> Self {
        Self::Setup(error)
    }
}

/// Prepare a PDF, send it once via SIP, and finalize the archive.
///
/// # Safety
///
/// The library path must identify a trusted SpanDSP 0.0.6 shared library.
pub unsafe fn send_sip(
    options: CallOptions<'_>,
    library: &Path,
    source: &Path,
    archive_root: &Path,
    resolution: impl Into<ResolutionPreference>,
    progress: impl FnMut(Progress),
) -> Result<ArchivedResult, SendError> {
    let library = library.canonicalize()?;
    // SAFETY: the caller supplies a trusted shared library.
    let engine = unsafe { Library::load(&library)? };
    send_with_engine(
        options,
        &engine,
        source,
        archive_root,
        resolution,
        SendPresentation::default(),
        progress,
    )
}

#[cfg(feature = "static-spandsp")]
/// Send with the SpanDSP implementation linked into the executable.
pub fn send_sip_linked(
    options: CallOptions<'_>,
    source: &Path,
    archive_root: &Path,
    resolution: impl Into<ResolutionPreference>,
    style: ReportStyle,
    progress: impl FnMut(Progress),
) -> Result<ArchivedResult, SendError> {
    send_sip_linked_with_options(
        options,
        source,
        archive_root,
        resolution,
        style.into(),
        progress,
    )
}

#[cfg(feature = "static-spandsp")]
pub fn send_sip_linked_with_options(
    options: CallOptions<'_>,
    source: &Path,
    archive_root: &Path,
    resolution: impl Into<ResolutionPreference>,
    presentation: SendPresentation,
    progress: impl FnMut(Progress),
) -> Result<ArchivedResult, SendError> {
    send_with_engine(
        options,
        &Library::linked(),
        source,
        archive_root,
        resolution,
        presentation,
        progress,
    )
}

fn send_with_engine(
    options: CallOptions<'_>,
    library: &Library,
    source: &Path,
    archive_root: &Path,
    resolution: impl Into<ResolutionPreference>,
    presentation: SendPresentation,
    mut progress: impl FnMut(Progress),
) -> Result<ArchivedResult, SendError> {
    presentation.cancel.check()?;
    progress(Progress::PreparingDocument);
    let archive = PendingArchive::prepare_for(
        archive_root,
        source,
        options.registrar,
        options.mode,
        options.destination,
        resolution.into(),
        &presentation,
    )?;
    progress(Progress::ArchiveReady(archive.directory().to_owned()));
    let tiff = archive.directory().join("prepared/document.tiff");
    let (primary, alternatives) = archive.fallback_tiffs();
    let fallbacks = ResolutionFallbacks {
        primary,
        alternatives,
    };
    let pages = u16::try_from(archive.prepared_raster().pages().len())
        .expect("preparation bounds page count");
    let result = send_fax_with_engine(
        options,
        library,
        &tiff,
        Some(&fallbacks),
        pages,
        &presentation.cancel,
        &mut progress,
    );
    progress(Progress::SavingArchive);
    let delivery = result.as_ref().map_or(Outcome::Failed, |fax| fax.delivery);
    let directory = archive.directory().to_owned();
    archive
        .finish_sip(result)
        .map_err(|source| SendError::Archive {
            directory,
            delivery,
            source,
        })
}
