use openfax::document::{prepare_pdf_raster, Resolution, ResolutionPreference};
use openfax::media::Mode;
use openfax::sip::{parse_registrar, CallOptions};
use openfax::workflow::{self, Progress};
use openfax::Outcome;
use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal, Read},
    path::Path,
    process::ExitCode,
};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args == ["--version"] {
        println!("OpenFax {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match args.first().and_then(|argument| argument.to_str()) {
        Some("prepare") => return prepare(&args[1..]),
        Some("send-sip") => return send_sip(&args[1..]),
        Some("media-check") => return media_check(&args[1..]),
        Some("verify-archive") => return verify_archive(&args[1..]),
        _ => {}
    }
    let Ok(args) = args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("Invalid command or network arguments. Use --help.");
        return ExitCode::from(2);
    };
    if args.is_empty() || args == ["--help"] {
        println!("OpenFax prepare INPUT.pdf NEW_DIR [--resolution MODE | --fine]");
        println!("OpenFax sip-check REGISTRAR USER --password-stdin");
        println!("OpenFax media-check SPANDSP_LIBRARY|--linked INPUT.pdf [--resolution MODE]");
        println!("OpenFax verify-archive ARCHIVE_DIR");
        println!("{SIP_SEND_USAGE}");
        println!("Resolution modes: {RESOLUTION_MODES}");
        return ExitCode::SUCCESS;
    }
    if args[0] == "sip-check" {
        return check_sip(&args[1..]);
    }
    eprintln!("Invalid arguments. Use --help.");
    ExitCode::from(2)
}

fn verify_archive(args: &[OsString]) -> ExitCode {
    let [directory] = args else {
        eprintln!("Usage: OpenFax verify-archive ARCHIVE_DIR");
        return ExitCode::from(2);
    };
    match openfax::archive::verify(Path::new(directory)) {
        Ok(count) => {
            println!("Verified SHA-256 checksums for {count} files");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Archive verification failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn media_check(args: &[OsString]) -> ExitCode {
    let Some(([library, input], resolution)) = offline_raster_arguments(args) else {
        eprintln!(
            "Usage: OpenFax media-check SPANDSP_LIBRARY|--linked INPUT.pdf [--resolution MODE]"
        );
        return ExitCode::from(2);
    };
    let run = || {
        let prepared = prepare_pdf_raster(Path::new(input), resolution)?;
        // The operator explicitly supplies a trusted SpanDSP 0.0.6 library.
        let result = if library == "--linked" {
            #[cfg(feature = "static-spandsp")]
            {
                openfax::media::check_linked_raster_loopback(&prepared)?
            }
            #[cfg(not(feature = "static-spandsp"))]
            {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "rebuild with --features static-spandsp to use --linked",
                ));
            }
        } else {
            let path = Path::new(library).canonicalize()?;
            // SAFETY: the operator supplies a trusted shared library.
            unsafe { openfax::media::check_raster_loopback(&path, &prepared) }?
        };
        let pages = prepared.pages().len();
        for (label, transfer) in [
            ("G.711 PCMA", &result.g711_pcma),
            ("T.38 IFP", &result.t38_ifp),
        ] {
            let grid = transfer
                .raster
                .accepted_by_cfr
                .map_or("Unconfirmed", |raster| raster.label());
            let ecm = match transfer.raster.accepted_ecm {
                Some(true) => "enabled",
                Some(false) => "disabled",
                None => "unknown",
            };
            println!(
                "{label}: caller T.30 {}, receiver T.30 {}, {}/{} pages, {} ms of media, received rows {:?}",
                transfer.caller_t30_code,
                transfer.receiver_t30_code,
                transfer.received_pages,
                pages,
                transfer.media_duration_ms,
                transfer.received_page_rows
            );
            println!(
                "  {grid}, ECM {ecm}, received widths {:?}",
                transfer.received_page_widths
            );
        }
        Ok::<bool, io::Error>(result.g711_pcma.passed(pages) && result.t38_ifp.passed(pages))
    };
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Media check failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn display_progress() -> impl FnMut(Progress) {
    |event| match event {
        Progress::PreparingDocument => eprintln!("Preparing the PDF"),
        Progress::ArchiveReady(path) => println!("Local archive at {}", path.display()),
        Progress::Connecting => eprintln!("Connecting to the fax endpoint"),
        Progress::Dialing => eprintln!("Dialing and waiting for an answer"),
        Progress::NegotiatingMedia => eprintln!("Negotiating fax media"),
        Progress::WaitingForT38 => eprintln!("Waiting for the T.38 switch"),
        Progress::FaxTransport(mode) => eprintln!("Fax media {}", mode.name()),
        Progress::Sending => eprintln!("Transferring fax data"),
        Progress::FaxRasterFallback(grid) => {
            eprintln!("Receiver capabilities selected {}", grid.label())
        }
        Progress::FaxErrorCorrection(enabled) => eprintln!(
            "Negotiated ECM {}",
            if enabled { "enabled" } else { "disabled" }
        ),
        Progress::FaxRasterAccepted(mode) => eprintln!("Peer accepted {} fax raster", mode.label()),
        Progress::ModemPages { sent, total } => {
            eprintln!("Fax modem reports {sent}/{total} pages sent");
        }
        Progress::ClosingConnection => eprintln!("Closing the fax connection"),
        Progress::SavingArchive => eprintln!("Saving the transmission report"),
        _ => {}
    }
}

fn archive_exit(result: Result<openfax::archive::ArchivedResult, workflow::SendError>) -> ExitCode {
    match result {
        Ok(result) => {
            if let Some(error) = &result.error {
                eprintln!("{error}");
            }
            println!("Delivery status: {:?}", result.delivery);
            println!("Report at {}", result.report_path().display());
            match result.delivery {
                Outcome::Confirmed => ExitCode::SUCCESS,
                Outcome::Failed => ExitCode::FAILURE,
                Outcome::Partial | Outcome::Unconfirmed => ExitCode::from(3),
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

const SIP_SEND_USAGE: &str = "OpenFax send-sip REGISTRAR USER DESTINATION auto|g711|t38|t38-switch SPANDSP_LIBRARY|--linked INPUT.pdf ARCHIVE_DIR --password-stdin [--resolution MODE] [--strict-resolution]";
const RESOLUTION_MODES: &str =
    "auto, standard, fine, superfine, 300x300, r16, 300x600, 400x800, 600x600, 600x1200, 1200x1200";

fn sip_resolution_policy(args: &[OsString]) -> Option<ResolutionPreference> {
    let mut quality = None;
    let mut strict = false;
    let mut options = args.iter();
    while let Some(option) = options.next() {
        let value = match option.to_str()? {
            "--strict-resolution" if !strict => {
                strict = true;
                continue;
            }
            "--resolution" => options.next()?.to_str()?,
            "--auto-resolution" => "auto",
            "--standard" => "standard",
            "--fine" => "fine",
            "--superfine" => "superfine",
            _ => return None,
        };
        if quality.replace(value).is_some() {
            return None;
        }
    }
    match (quality.unwrap_or("auto"), strict) {
        ("auto", false) => Some(ResolutionPreference::Automatic),
        ("auto", true) => None,
        (mode, true) => Some(ResolutionPreference::Exact(mode.parse().ok()?)),
        (mode, false) => Some(ResolutionPreference::Prefer(mode.parse().ok()?)),
    }
}

fn sip_usage() -> ExitCode {
    eprintln!("Usage: {SIP_SEND_USAGE}");
    eprintln!("Resolution modes: {RESOLUTION_MODES}");
    ExitCode::from(2)
}

fn send_sip(args: &[OsString]) -> ExitCode {
    let [registrar, user, destination, mode, library, input, directory, option, flags @ ..] = args
    else {
        return sip_usage();
    };
    let Some(resolution) = sip_resolution_policy(flags) else {
        return sip_usage();
    };
    let registrar = registrar.to_str().and_then(parse_registrar);
    let mode = match mode.to_str() {
        Some("auto") => Some(Mode::Auto),
        Some("g711") => Some(Mode::G711),
        Some("t38") => Some(Mode::T38),
        Some("t38-switch") => Some(Mode::T38Switch),
        _ => None,
    };
    let (Some(registrar), Some(username), Some(destination), Some(mode)) =
        (registrar, user.to_str(), destination.to_str(), mode)
    else {
        return sip_usage();
    };
    if option != "--password-stdin" {
        return sip_usage();
    }
    let password = match read_sip_password() {
        Ok(password) => password,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let options = CallOptions {
        registrar,
        username,
        password: &password,
        destination,
        mode,
    };
    let result = if library == "--linked" {
        #[cfg(feature = "static-spandsp")]
        {
            workflow::send_sip_linked(
                options,
                Path::new(input),
                Path::new(directory),
                resolution,
                Default::default(),
                display_progress(),
            )
        }
        #[cfg(not(feature = "static-spandsp"))]
        {
            eprintln!("Rebuild with --features static-spandsp to use --linked.");
            return ExitCode::from(2);
        }
    } else {
        // SAFETY: the operator supplies a trusted SpanDSP 0.0.6 shared library.
        unsafe {
            workflow::send_sip(
                options,
                Path::new(library),
                Path::new(input),
                Path::new(directory),
                resolution,
                display_progress(),
            )
        }
    };
    archive_exit(result)
}

fn read_sip_password() -> io::Result<String> {
    if io::stdin().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Supply the SIP password through redirected standard input.",
        ));
    }
    let mut password = String::new();
    io::stdin().take(1026).read_to_string(&mut password)?;
    if password.ends_with('\n') {
        password.pop();
    }
    if password.ends_with('\r') {
        password.pop();
    }
    if password.is_empty() || password.len() > 1024 || password.contains(['\r', '\n', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Supply one nonempty line as the SIP password.",
        ));
    }
    Ok(password)
}

fn check_sip(args: &[String]) -> ExitCode {
    let [registrar, username, option] = args else {
        eprintln!("Usage: OpenFax sip-check REGISTRAR USER --password-stdin");
        return ExitCode::from(2);
    };
    if option != "--password-stdin" {
        eprintln!("Usage: OpenFax sip-check REGISTRAR USER --password-stdin");
        return ExitCode::from(2);
    }
    let Some(registrar) = parse_registrar(registrar) else {
        eprintln!("Specify a registrar IP address or IP address and port.");
        return ExitCode::from(2);
    };
    let password = match read_sip_password() {
        Ok(password) => password,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    match openfax::sip::check_registration(registrar, username, &password) {
        Ok(check) => {
            println!(
                "SIP registration confirmed at {} using {} Digest ({} s)",
                check.registrar,
                check.algorithm.name(),
                check.expiry_seconds
            );
            println!("Temporary contact removal confirmed");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("SIP registration check failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn prepare(args: &[OsString]) -> ExitCode {
    let Some(([input, directory], resolution)) = offline_raster_arguments(args) else {
        eprintln!("Usage: OpenFax prepare INPUT.pdf NEW_DIR [--resolution MODE | --fine]");
        return ExitCode::from(2);
    };
    let input = Path::new(input);
    let directory = Path::new(directory);
    match prepare_pdf_raster(input, resolution).and_then(|fax| {
        fax.write_bundle(directory)?;
        Ok(fax.pages().len())
    }) {
        Ok(pages) => {
            println!("Prepared {pages} pages in {}", directory.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Could not prepare {}: {error}", input.display());
            ExitCode::FAILURE
        }
    }
}

fn offline_raster_arguments(args: &[OsString]) -> Option<(&[OsString; 2], Resolution)> {
    let (base, flags) = args.split_first_chunk::<2>()?;
    let resolution = match flags {
        [] => Resolution::Standard,
        [flag] if flag == "--fine" => Resolution::Fine,
        [flag, mode] if flag == "--resolution" => mode.to_str()?.parse().ok()?,
        _ => return None,
    };
    Some((base, resolution))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sip_defaults_to_automatic_and_can_cap_or_require_a_grid() {
        let parse = |args: &[&str]| {
            sip_resolution_policy(&args.iter().map(OsString::from).collect::<Vec<_>>())
        };
        assert_eq!(parse(&[]), Some(ResolutionPreference::Automatic));
        assert_eq!(
            parse(&["--fine"]),
            Some(ResolutionPreference::Prefer(Resolution::Fine))
        );
        assert_eq!(
            parse(&["--resolution", "1200x1200", "--strict-resolution"]),
            Some(ResolutionPreference::Exact(Resolution::Dpi1200))
        );
        assert_eq!(parse(&["--strict-resolution"]), None);
        assert_eq!(parse(&["--resolution", "auto", "--fine"]), None);
        assert_eq!(parse(&["--resolution", "fake"]), None);
    }
}
