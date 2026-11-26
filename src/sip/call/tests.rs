use super::*;
use crate::{document::Resolution, media::RasterMode};
use std::fs::File;
use std::thread;

fn receive(socket: &UdpSocket) -> (String, SocketAddr) {
    let mut data = [0; 8192];
    let (size, peer) = socket.recv_from(&mut data).unwrap();
    (String::from_utf8(data[..size].to_vec()).unwrap(), peer)
}

fn header<'a>(message: &'a str, name: &str) -> &'a str {
    message
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .unwrap()
        .trim()
}

fn reply(
    socket: &UdpSocket,
    peer: SocketAddr,
    request: &str,
    status: &str,
    extra: &str,
    body: &str,
) {
    let to = header(request, "To:");
    let to = if tag(to).is_some() {
        to.to_owned()
    } else {
        format!("{to};tag=peer-test")
    };
    let wire = format!(
        "SIP/2.0 {status}\r\nVia: {}\r\nCall-ID: {}\r\nCSeq: {}\r\nFrom: {}\r\nTo: {to}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        header(request, "Via:"), header(request, "Call-ID:"), header(request, "CSeq:"),
        header(request, "From:"), body.len(),
    );
    socket.send_to(wire.as_bytes(), peer).unwrap();
}

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
}

#[test]
fn acknowledges_busy_without_starting_media() {
    let socket = socket();
    let peer = socket.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (invite, client) = receive(&socket);
        reply(&socket, client, &invite, "180 Ringing", "", "");
        reply(&socket, client, &invite, "486 Busy Here", "", "");
        let (ack, _) = receive(&socket);
        assert_eq!(header(&ack, "Via:"), header(&invite, "Via:"));
        assert_eq!(header(&ack, "CSeq:"), "1 ACK");
    });

    let registration = Registration::new(peer, "test-ua").unwrap();
    let mut trace = Trace {
        started: Instant::now(),
        events: Vec::new(),
        omitted: 0,
    };
    let mut call = Call::new(&registration, "12345", &mut trace).unwrap();
    assert_eq!(
        call.invite("v=0\r\n", "mock-password", INVITE_TIMEOUT)
            .unwrap()
            .status,
        486
    );
    server.join().unwrap();
    assert_eq!(
        trace
            .events
            .iter()
            .filter_map(|event| event.status)
            .collect::<Vec<_>>(),
        [180, 486]
    );
}

#[test]
fn acknowledges_direct_t38_rejection_without_redialing() {
    let socket = socket();
    let peer = socket.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (invite, client) = receive(&socket);
        assert!(invite.contains("m=image "));
        assert!(!invite.contains("m=audio "));
        reply(&socket, client, &invite, "488 Not Acceptable Here", "", "");
        let (ack, _) = receive(&socket);
        assert_eq!(header(&ack, "CSeq:"), "1 ACK");
    });
    let registration = Registration::new(peer, "test-ua").unwrap();
    let mut trace = Trace {
        started: Instant::now(),
        events: Vec::new(),
        omitted: 0,
    };
    let mut call = Call::new(&registration, "12345", &mut trace).unwrap();
    let offer = sdp::offer("127.0.0.1:45000".parse().unwrap(), 1, Mode::T38);
    assert_eq!(
        call.invite(&offer, "mock-password", INVITE_TIMEOUT)
            .unwrap()
            .status,
        488
    );
    server.join().unwrap();
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| event.direction == "out" && event.method == "INVITE")
            .count(),
        1
    );
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn transfers_two_pages_over_sip_g711() {
    real_media(Mode::G711, Resolution::Standard, None);
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn transfers_two_pages_over_sip_t38() {
    real_media(Mode::T38, Resolution::Standard, None);
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn transfers_two_pages_after_peer_switches_to_t38() {
    real_media(Mode::T38Switch, Resolution::Standard, None);
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn transfers_two_superfine_pages_after_peer_switches_to_t38() {
    real_media(Mode::T38Switch, Resolution::Superfine, None);
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn selects_standard_within_the_same_t38_call_when_fine_is_unavailable() {
    real_media(
        Mode::T38Switch,
        Resolution::Superfine,
        Some(Resolution::Standard),
    );
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn uses_fine_with_a_capable_g711_peer_in_automatic_mode() {
    real_media(Mode::G711, Resolution::Dpi1200, Some(Resolution::Fine));
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn automatic_prefers_superfine_on_a_capable_t38_peer() {
    real_media(
        Mode::T38,
        Resolution::Superfine,
        Some(Resolution::Superfine),
    );
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn automatic_uses_audio_when_the_receiver_does_not_offer_t38() {
    real_media(Mode::Auto, Resolution::Standard, None);
}

#[test]
#[ignore = "requires static-spandsp or OPENFAX_SPANDSP_006, and loopback UDP"]
fn automatic_switches_to_t38_before_image_data_on_the_same_call() {
    real_media_with_switch(Mode::Auto, Resolution::Fine, None, true);
}

fn real_media(mode: Mode, primary: Resolution, automatic_receiver: Option<Resolution>) {
    real_media_with_switch(mode, primary, automatic_receiver, mode == Mode::T38Switch);
}

fn real_media_with_switch(
    mode: Mode,
    primary: Resolution,
    automatic_receiver: Option<Resolution>,
    switch: bool,
) {
    let directory = tempfile::tempdir().unwrap();
    let tx = directory.path().join("source.tiff");
    let rx = directory.path().join("received.tiff");
    let received = rx.clone();
    crate::document::test_two_page_document_at(primary)
        .write_tiff(File::create(&tx).unwrap())
        .unwrap();
    let fallbacks = automatic_receiver.map(|_| ResolutionFallbacks {
        primary,
        alternatives: [Resolution::Fine, Resolution::Standard]
            .into_iter()
            .map(|resolution| {
                let path = directory.path().join(format!("{resolution:?}.tiff"));
                crate::document::test_two_page_document_at(resolution)
                    .write_tiff(File::create(&path).unwrap())
                    .unwrap();
                (resolution, path)
            })
            .collect(),
    });

    let sip = socket();
    let registrar = sip.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (register, peer) = receive(&sip);
        assert!(register.starts_with("REGISTER "));
        reply(&sip, peer, &register, "401 Unauthorized", "WWW-Authenticate: Digest realm=\"test\", nonce=\"reg\", algorithm=SHA-256, qop=\"auth\"\r\n", "");
        let (register, _) = receive(&sip);
        assert!(register.contains("Authorization: Digest "));
        let contact = header(&register, "Contact:");
        reply(
            &sip,
            peer,
            &register,
            "200 OK",
            &format!("Contact: {contact}\r\n"),
            "",
        );

        let (invite, _) = receive(&sip);
        reply(
            &sip,
            peer,
            &invite,
            "407 Proxy Authentication Required",
            "Proxy-Authenticate: Digest realm=\"test\", nonce=\"call\", algorithm=MD5\r\n",
            "",
        );
        let (ack, _) = receive(&sip);
        assert_eq!(header(&ack, "CSeq:"), "1 ACK");
        assert_eq!(header(&ack, "Via:"), header(&invite, "Via:"));

        let (invite, _) = receive(&sip);
        assert!(invite.starts_with("INVITE sip:12345@"));
        assert!(invite.contains("Proxy-Authorization: Digest "));
        assert_ne!(header(&invite, "Via:"), header(&ack, "Via:"));
        let offer = invite.split_once("\r\n\r\n").unwrap().1;
        let info = sdp::answer(offer, mode).unwrap();
        let audio = socket();
        audio.connect(info.peer).unwrap();
        let media = socket();
        if !switch {
            media.connect(info.peer).unwrap();
        }
        let first_media = if switch { &audio } else { &media };
        let engine = crate::media::test_library();
        let peer_mode = if switch { Mode::T38 } else { mode };
        let mut fax = Fax::receiver(&engine, peer_mode, &rx, 300).unwrap();
        match automatic_receiver {
            Some(Resolution::Standard) => fax.limit_receiver_resolution(false),
            Some(Resolution::Fine) => {
                fax.limit_receiver_resolution(true);
                fax.disable_receiver_ecm();
            }
            _ => {}
        }
        let body = sdp::offer(first_media.local_addr().unwrap(), 8712, mode)
            .replace("Datagram:1200", "Datagram:300");
        let extra = format!("Contact: <sip:fax@{registrar}>\r\nContent-Type: application/sdp\r\n");
        reply(&sip, peer, &invite, "180 Ringing", "", "");
        reply(&sip, peer, &invite, "200 OK", &extra, &body);

        let (ack, _) = receive(&sip);
        assert_eq!(header(&ack, "CSeq:"), "2 ACK");
        assert_ne!(header(&ack, "Via:"), header(&invite, "Via:"));
        assert!(ack.starts_with(&format!("ACK sip:fax@{registrar} ")));
        reply(&sip, peer, &invite, "200 OK", &extra, &body);

        if switch {
            let mut tone = [0; 2048];
            let bytes = audio.recv(&mut tone).unwrap();
            assert_eq!(bytes, 172); // One RTP header plus 160 PCMA samples.
            let image = sdp::offer(media.local_addr().unwrap(), 8713, Mode::T38)
                .replace("m=image ", "m=audio 0 RTP/AVP 8\r\nm=image ")
                .replace("Datagram:1200", "Datagram:300");
            let request = |method: &str, body: &str| {
                format!(
                "{method} sip:test-ua@{peer} SIP/2.0\r\nVia: SIP/2.0/UDP {registrar};branch=z9hG4bKswitch-{method}\r\nFrom: {}\r\nTo: {}\r\nCall-ID: {}\r\nCSeq: 100 {method}\r\nContact: <sip:fax@{registrar}>\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{body}",
                header(&ack, "To:"), header(&ack, "From:"), header(&ack, "Call-ID:"), body.len(),
            )
            };
            let re_invite = request("INVITE", &image);
            sip.send_to(re_invite.as_bytes(), peer).unwrap();
            let (mut switched, _) = receive(&sip);
            if switched.starts_with("ACK ") {
                assert_eq!(switched, ack);
                (switched, _) = receive(&sip);
            }
            assert!(switched.starts_with("SIP/2.0 200 "), "{switched}");
            let body = switched.split_once("\r\n\r\n").unwrap().1;
            assert!(body.contains("m=audio 0 RTP/AVP 8"));
            let (_, clean) = body.split_once("m=audio 0 RTP/AVP 8\r\n").unwrap();
            let endpoint = body.lines().find(|line| line.starts_with("c=")).unwrap();
            let peer_media = sdp::answer(&format!("v=0\r\n{endpoint}\r\n{clean}"), Mode::T38)
                .unwrap()
                .peer;
            media.connect(peer_media).unwrap();
            sip.send_to(re_invite.as_bytes(), peer).unwrap();
            let (repeat, _) = receive(&sip);
            assert_eq!(repeat, switched);
            sip.send_to(request("ACK", "").as_bytes(), peer).unwrap();
        }
        media.set_nonblocking(true).unwrap();
        sip.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut due = Instant::now();
        let mut extra_ack = switch;
        loop {
            assert!(Instant::now() < deadline, "timeout on mock SIP call");
            fax.step(&media).unwrap();
            let mut data = [0; 8192];
            match sip.recv_from(&mut data) {
                Ok((size, _)) => {
                    let request = std::str::from_utf8(&data[..size]).unwrap();
                    if request.starts_with("BYE ") {
                        assert!(extra_ack);
                        assert_eq!(fax.status().completion_code, Some(0));
                        reply(&sip, peer, request, "200 OK", "", "");
                        break;
                    }
                    if request.starts_with("ACK ") {
                        assert_eq!(request, ack);
                        extra_ack = true;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("{error}"),
            }
            due = (due + FRAME_TIME).max(Instant::now());
            thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        sip.set_nonblocking(false).unwrap();
        let (release, _) = receive(&sip);
        assert_eq!(header(&release, "Expires:"), "0");
        reply(&sip, peer, &release, "200 OK", "", "");
    });

    let mut progress = Vec::new();
    let result = send_fax_with_engine(
        CallOptions {
            registrar,
            username: "test-ua",
            password: "mock-password",
            destination: "12345",
            mode,
        },
        &crate::media::test_library(),
        &tx,
        fallbacks.as_ref(),
        2,
        &Cancellation::default(),
        |event| progress.push(event),
    )
    .unwrap();
    server.join().unwrap();
    assert_eq!(result.delivery, Outcome::Confirmed, "{result:?}");
    assert!(result.cleanup_errors.is_empty(), "{result:?}");
    assert!(result.media_packets_received > 0);
    let media = if switch || mode == Mode::T38 {
        Mode::T38
    } else {
        Mode::G711
    };
    assert_eq!(result.established_media, Some(media));
    let raster = result.t30.unwrap().raster;
    let selected_resolution = automatic_receiver.unwrap_or(primary);
    let selected = match selected_resolution {
        Resolution::Standard => RasterMode::Standard,
        Resolution::Fine => RasterMode::Fine,
        Resolution::Superfine => RasterMode::Superfine,
        _ => unreachable!("SIP test selects an R8 receiver"),
    };
    assert_eq!(raster.last_dcs, Some(selected));
    assert_eq!(raster.accepted_by_cfr, Some(selected));
    assert_eq!(
        raster.receiver_dis.unwrap().fine,
        automatic_receiver != Some(Resolution::Standard)
    );
    if primary == Resolution::Superfine {
        assert_eq!(
            raster.receiver_dis.unwrap().superfine,
            automatic_receiver.unwrap_or(primary) == Resolution::Superfine
        );
    }
    assert_eq!(
        raster.standard_fallback_selected,
        automatic_receiver == Some(Resolution::Standard)
    );
    let mut expected = vec![
        Progress::Connecting,
        Progress::Dialing,
        Progress::NegotiatingMedia,
    ];
    if mode == Mode::T38Switch {
        expected.push(Progress::WaitingForT38);
    }
    expected.push(Progress::Sending);
    if mode == Mode::Auto && switch {
        expected.push(Progress::FaxTransport(Mode::G711));
    }
    expected.push(Progress::FaxTransport(media));
    if selected_resolution != primary {
        expected.push(Progress::FaxRasterFallback(selected_resolution));
    }
    let ecm = automatic_receiver != Some(Resolution::Fine);
    assert_eq!(raster.accepted_ecm, Some(ecm));
    expected.extend([
        Progress::FaxRasterAccepted(selected),
        Progress::FaxErrorCorrection(ecm),
        Progress::ModemPages { sent: 1, total: 2 },
        Progress::ModemPages { sent: 2, total: 2 },
        Progress::ClosingConnection,
    ]);
    assert_eq!(progress, expected);
    let fallback_for_result = (selected_resolution != primary).then_some(selected_resolution);
    assert_eq!(raster.selected_fallback(), fallback_for_result);
    let selected_path = fallbacks
        .as_ref()
        .and_then(|options| {
            options.alternatives.iter().find_map(|(resolution, path)| {
                (Some(*resolution) == fallback_for_result).then_some(path)
            })
        })
        .unwrap_or(&tx);
    assert_eq!(
        crate::media::tiff_page_rows(File::open(received).unwrap()).unwrap(),
        crate::media::tiff_page_rows(File::open(selected_path).unwrap()).unwrap()
    );
}

#[test]
fn cancels_a_ringing_call_and_acknowledges_termination() {
    ringing_call_cancel(false);
}

#[test]
fn operator_can_abort_a_ringing_call_before_its_timeout() {
    ringing_call_cancel(true);
}

fn ringing_call_cancel(operator_abort: bool) {
    let cancellation = Cancellation::default();
    let server_cancel = cancellation.clone();
    let sip = socket();
    let peer = sip.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (invite, client) = receive(&sip);
        reply(&sip, client, &invite, "180 Ringing", "", "");
        if operator_abort {
            server_cancel.request();
        }
        let (cancel, _) = receive(&sip);
        assert!(cancel.starts_with("CANCEL "));
        assert_eq!(header(&cancel, "Via:"), header(&invite, "Via:"));
        assert_eq!(header(&cancel, "To:"), header(&invite, "To:"));
        assert_eq!(header(&cancel, "CSeq:"), "1 CANCEL");
        reply(&sip, client, &cancel, "200 OK", "", "");
        reply(&sip, client, &invite, "487 Request Terminated", "", "");
        let (ack, _) = receive(&sip);
        assert_eq!(header(&ack, "Via:"), header(&invite, "Via:"));
        assert_eq!(header(&ack, "CSeq:"), "1 ACK");
    });
    let registration = Registration::new(peer, "test-ua").unwrap();
    let mut trace = Trace {
        started: Instant::now(),
        events: Vec::new(),
        omitted: 0,
    };
    let mut call = Call::new(&registration, "12345", &mut trace).unwrap();
    call.cancel = cancellation;
    let timeout = if operator_abort {
        Duration::from_secs(20)
    } else {
        Duration::from_millis(200)
    };
    let result = call.invite("v=0\r\n", "mock-password", timeout).unwrap();
    assert_eq!(result.status, 487);
    assert!(call.cancelled);
    server.join().unwrap();
}
