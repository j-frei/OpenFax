//! Single-dialog outgoing fax calls through a trusted LAN SIP peer.

use super::{
    digest::Challenge, invalid, parameter, parse_message, random_hex, register, sdp, status_error,
    Registration, Response,
};
use crate::media::{
    network::{CallingTone, Fax},
    Library, Mode, ResolutionFallbacks, T30Status,
};
use crate::workflow::{Cancellation, Progress};
use crate::Outcome;
use serde::Serialize;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

const INVITE_TIMEOUT: Duration = Duration::from_secs(32);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(8);
const FRAME_TIME: Duration = Duration::from_millis(20);
const MEDIA_PAGE_TIMEOUT: Duration = Duration::from_secs(600);
const MEDIA_CALL_TIMEOUT: Duration = Duration::from_secs(7200);
const SWITCH_TIMEOUT: Duration = Duration::from_secs(30);

pub struct CallOptions<'a> {
    pub registrar: SocketAddr,
    pub username: &'a str,
    pub password: &'a str,
    pub destination: &'a str,
    pub mode: Mode,
}

#[derive(Debug, Serialize)]
pub struct SipEvent {
    pub elapsed_ms: u64,
    pub direction: &'static str,
    pub method: &'static str,
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SipFaxResult {
    pub mode: Mode,
    pub delivery: Outcome,
    pub invite_status: Option<u16>,
    pub established_media: Option<Mode>,
    pub remote_cleared: bool,
    pub t30: Option<T30Status>,
    pub media_packets_sent: u64,
    pub media_packets_received: u64,
    #[serde(skip_serializing)]
    pub protocol: Vec<SipEvent>,
    pub omitted_protocol_events: usize,
    pub error: Option<String>,
    pub cleanup_errors: Vec<String>,
}

/// Send a prepared TIFF in one direct SIP call. Saves no credentials.
///
/// # Safety
///
/// `library_path` must refer to a trusted library with the SpanDSP 0.0.6 C ABI.
/// The TIFF and page count must come from the same prepared fax document.
pub unsafe fn send_fax(
    options: CallOptions<'_>,
    library_path: &Path,
    tiff: &Path,
    expected_pages: u16,
) -> io::Result<SipFaxResult> {
    // SAFETY: the caller upholds the shared library, input TIFF, and page count contract.
    unsafe { send_fax_with_progress(options, library_path, tiff, None, expected_pages, |_| {}) }
}

/// The caller must uphold the safety requirements of `send_fax`.
pub(crate) unsafe fn send_fax_with_progress(
    options: CallOptions<'_>,
    library_path: &Path,
    tiff: &Path,
    fallbacks: Option<&ResolutionFallbacks>,
    expected_pages: u16,
    progress: impl FnMut(Progress),
) -> io::Result<SipFaxResult> {
    // SAFETY: documented library requirement is upheld by the caller.
    let library = unsafe { Library::load(library_path)? };
    send_fax_with_engine(
        options,
        &library,
        tiff,
        fallbacks,
        expected_pages,
        &Cancellation::default(),
        progress,
    )
}

pub(crate) fn send_fax_with_engine(
    options: CallOptions<'_>,
    library: &Library,
    tiff: &Path,
    fallbacks: Option<&ResolutionFallbacks>,
    expected_pages: u16,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
) -> io::Result<SipFaxResult> {
    cancel.check()?;
    if expected_pages == 0
        || options.destination.is_empty()
        || options.destination.len() > 32
        || !options
            .destination
            .bytes()
            .all(|byte| byte.is_ascii_digit())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "specify destination digits and a nonempty document",
        ));
    }
    progress(Progress::Connecting);
    let (registration, _) = register(options.registrar, options.username, options.password)?;
    let started = Instant::now();
    let mut trace = Trace {
        started,
        events: Vec::new(),
        omitted: 0,
    };
    trace.record("in", "REGISTER", Some(200));
    let mut result = SipFaxResult {
        mode: options.mode,
        delivery: Outcome::Failed,
        invite_status: None,
        established_media: None,
        remote_cleared: false,
        t30: None,
        media_packets_sent: 0,
        media_packets_received: 0,
        protocol: Vec::new(),
        omitted_protocol_events: 0,
        error: None,
        cleanup_errors: Vec::new(),
    };

    let run = (|| {
        let local = registration.socket.local_addr()?;
        let media_socket = UdpSocket::bind((local.ip(), 0))?;
        media_socket.set_nonblocking(true)?;
        // Catch incompatible modem libraries before placing a call.
        let mut fax = Fax::sender(library, options.mode, tiff, sdp::MAX_DATAGRAM)?;
        if let Some(fallbacks) = fallbacks {
            fax.enable_resolution_fallbacks(fallbacks)?;
        }
        let mut call = Call::new(&registration, options.destination, &mut trace)?;
        call.cancel = cancel.clone();
        cancel.check()?;
        let session_id = u64::from_str_radix(&random_hex::<8>()?, 16).expect("hex format");
        let sdp = sdp::offer(media_socket.local_addr()?, session_id, options.mode);
        progress(Progress::Dialing);
        let answer = call.invite(&sdp, options.password, INVITE_TIMEOUT)?;
        result.invite_status = Some(answer.status);
        if !(200..300).contains(&answer.status) {
            cancel.check()?;
            return Err(status_error("INVITE", answer.status));
        }
        let mut dialog = call.establish(&answer)?;
        let media = (|| {
            cancel.check()?;
            if dialog.cancelled {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "call answered after cancellation",
                ));
            }
            progress(Progress::NegotiatingMedia);
            if !answer
                .value("Content-Type")
                .or_else(|| answer.value("c"))
                .is_some_and(|value| {
                    value
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .eq_ignore_ascii_case("application/sdp")
                })
            {
                return Err(invalid("SIP answer did not include SDP"));
            }
            let mut answer = sdp::answer(&answer.body, options.mode)?;
            media_socket.connect(answer.peer)?;
            let t38_socket;
            let mut alternate = None;
            if options.mode == Mode::Auto {
                let socket = UdpSocket::bind((local.ip(), 0))?;
                socket.set_nonblocking(true)?;
                let mut packet = Fax::sender(library, Mode::T38, tiff, sdp::MAX_DATAGRAM)?;
                if let Some(fallbacks) = fallbacks {
                    packet.enable_resolution_fallbacks(fallbacks)?;
                }
                alternate = Some(T38Transition {
                    socket,
                    packet,
                    session_id: session_id.wrapping_add(1),
                });
            }
            let socket = if options.mode == Mode::T38Switch {
                progress(Progress::WaitingForT38);
                t38_socket = UdpSocket::bind((local.ip(), 0))?;
                t38_socket.set_nonblocking(true)?;
                let mut tone = CallingTone::new(library)?;
                answer = call.switch_to_t38(
                    &mut dialog,
                    &media_socket,
                    &t38_socket,
                    &mut tone,
                    session_id.wrapping_add(1),
                )?;
                t38_socket.connect(answer.peer)?;
                &t38_socket
            } else {
                &media_socket
            };
            fax.set_datagram_limit(answer.max_datagram);
            if !answer.redundancy {
                fax.disable_redundancy();
            }
            progress(Progress::Sending);
            result.established_media = Some(match options.mode {
                Mode::Auto | Mode::G711 => Mode::G711,
                Mode::T38 | Mode::T38Switch => Mode::T38,
            });
            progress(Progress::FaxTransport(result.established_media.unwrap()));
            call.media(
                &mut dialog,
                &mut fax,
                socket,
                alternate,
                expected_pages,
                |event| {
                    if let Progress::FaxTransport(mode) = event {
                        result.established_media = Some(mode);
                    }
                    progress(event);
                },
            )
        })();

        result.media_packets_sent = fax.packets_sent;
        result.media_packets_received = fax.packets_received;
        let status = fax.status();
        if let Some(code) = status.completion_code {
            call.trace.record_detail(
                "local",
                "T.30 phase E",
                None,
                Some(format!(
                    "code {code}; pages {}",
                    status.pages_sent.unwrap_or_default()
                )),
            );
        }
        if fax.packets_sent != 0 && !status.raster.unsupported_resolution {
            result.delivery =
                if status.completion_code == Some(0) && status.pages_sent == Some(expected_pages) {
                    Outcome::Confirmed
                } else {
                    Outcome::Unconfirmed
                };
        }
        if fax.packets_sent != 0 || status.raster.receiver_dis.is_some() {
            result.t30 = Some(status);
        }
        progress(Progress::ClosingConnection);
        if !dialog.remote_cleared {
            if let Err(error) = call.terminate(&mut dialog) {
                result.cleanup_errors.push(error.to_string());
            }
        }
        result.remote_cleared = dialog.remote_cleared;
        media
    })();
    result.error = run.err().map(|error| error.to_string()).or_else(|| {
        result.t30.as_ref().and_then(|status| {
            if result.remote_cleared
                && result.established_media == Some(Mode::G711)
                && status.raster.receiver_dis.is_none()
                && status.completion_code.is_some_and(|code| code != 0)
            {
                return Some("The peer hung up before announcing fax capabilities. Check that the recipient number reaches a fax.".into());
            }
            status
                .completion_code
                .filter(|code| *code != 0)
                .and(status.completion_message.clone())
        })
    });
    if let Err(error) = registration.unregister(options.password) {
        result.cleanup_errors.push(error.to_string());
    } else {
        trace.record("in", "REGISTER removal", Some(200));
    }
    result.protocol = trace.events;
    result.omitted_protocol_events = trace.omitted;
    Ok(result)
}

struct T38Transition<'a> {
    socket: UdpSocket,
    packet: Fax<'a>,
    session_id: u64,
}

struct Trace {
    started: Instant,
    events: Vec<SipEvent>,
    omitted: usize,
}

impl Trace {
    fn record(&mut self, direction: &'static str, method: &'static str, status: Option<u16>) {
        self.record_detail(direction, method, status, None);
    }

    fn record_detail(
        &mut self,
        direction: &'static str,
        method: &'static str,
        status: Option<u16>,
        detail: Option<String>,
    ) {
        if self.events.len() == 4096 {
            self.omitted += 1;
        } else {
            self.events.push(SipEvent {
                elapsed_ms: self.started.elapsed().as_millis() as u64,
                direction,
                method,
                status,
                detail,
            });
        }
    }
}

struct Call<'a, 't> {
    registration: &'a Registration,
    call_id: String,
    from: String,
    to: String,
    destination: String,
    local: SocketAddr,
    sequence: u32,
    invite_branch: String,
    cancelled: bool,
    // The UDP peer is intentionally kept as the outbound proxy for all signaling.
    trace: &'t mut Trace,
    buffer: Vec<u8>,
    cancel: Cancellation,
    prior_ack: Option<(String, u32, String)>,
}

struct Dialog {
    to: String,
    target: String,
    routes: Vec<String>,
    invite_seq: u32,
    invite_ack: String,
    remote_cleared: bool,
    cancelled: bool,
    switch_reply: Option<SwitchReply>,
}

struct SwitchReply {
    sequence: u32,
    branch: String,
    response: String,
    remote: sdp::Answer,
    acknowledged: bool,
}

struct Request<'a> {
    method: &'static str,
    uri: &'a str,
    to: &'a str,
    branch: &'a str,
    sequence: u32,
    routes: &'a [String],
    body: &'a str,
    auth: Option<&'a str>,
}

impl<'a, 't> Call<'a, 't> {
    fn new(registration: &'a Registration, digits: &str, trace: &'t mut Trace) -> io::Result<Self> {
        let local = registration.socket.local_addr()?;
        let host = registration
            .uri
            .strip_prefix("sip:")
            .expect("SIP registrar URI");
        let destination = format!("sip:{digits}@{host}");
        Ok(Self {
            registration,
            call_id: format!("{}@{}", random_hex::<16>()?, local.ip()),
            from: format!(
                "<{}>;tag={}",
                registration.address_of_record,
                random_hex::<12>()?
            ),
            to: format!("<{destination}>"),
            destination,
            local,
            sequence: 0,
            invite_branch: String::new(),
            cancelled: false,
            trace,
            buffer: vec![0; 65535],
            cancel: Cancellation::default(),
            prior_ack: None,
        })
    }

    fn socket(&self) -> &UdpSocket {
        &self.registration.socket
    }

    fn request(&self, request: Request<'_>) -> String {
        let Request {
            method,
            uri,
            to,
            branch,
            sequence,
            routes,
            body,
            auth,
        } = request;
        let mut wire = format!(
            "{method} {uri} SIP/2.0\r\nVia: SIP/2.0/UDP {};branch={branch};rport\r\nMax-Forwards: 70\r\nFrom: {}\r\nTo: {to}\r\nCall-ID: {}\r\nCSeq: {sequence} {method}\r\nUser-Agent: OpenFax\r\n",
            self.local, self.from, self.call_id,
        );
        for route in routes {
            wire.push_str(&format!("Route: {route}\r\n"));
        }
        if method == "INVITE" {
            wire.push_str(&format!(
                "Contact: <{}>\r\nAllow: INVITE, ACK, CANCEL, BYE, OPTIONS\r\n",
                self.registration.contact
            ));
        }
        if let Some(auth) = auth {
            wire.push_str(auth);
            wire.push_str("\r\n");
        }
        if !body.is_empty() {
            wire.push_str("Content-Type: application/sdp\r\n");
        }
        wire.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        wire
    }

    fn tx(&mut self, method: &'static str, wire: &str) -> io::Result<()> {
        self.socket().send(wire.as_bytes())?;
        self.trace.record("out", method, None);
        Ok(())
    }

    fn invite(&mut self, offer: &str, password: &str, timeout: Duration) -> io::Result<Response> {
        let mut authorization = None;
        for _ in 0..2 {
            self.cancel.check()?;
            self.sequence += 1;
            self.invite_branch = branch()?;
            let wire = self.request(Request {
                method: "INVITE",
                uri: &self.destination,
                to: &self.to,
                branch: &self.invite_branch,
                sequence: self.sequence,
                routes: &[],
                body: offer,
                auth: authorization.as_deref(),
            });
            let reply = self.wait_invite(&wire, timeout)?;
            if reply.status >= 300 {
                let to = reply
                    .value("To")
                    .or_else(|| reply.value("t"))
                    .unwrap_or(&self.to);
                let ack = self.request(Request {
                    method: "ACK",
                    uri: &self.destination,
                    to,
                    branch: &self.invite_branch,
                    sequence: self.sequence,
                    routes: &[],
                    body: "",
                    auth: None,
                });
                self.tx("ACK", &ack)?;
                self.prior_ack = Some((self.invite_branch.clone(), self.sequence, ack));
            }
            if !self.cancelled && authorization.is_none() && matches!(reply.status, 401 | 407) {
                let mut challenge = Challenge::from_response(&reply)?;
                authorization = Some(challenge.header(
                    &self.registration.username,
                    password,
                    "INVITE",
                    &self.destination,
                )?);
            } else {
                return Ok(reply);
            }
        }
        unreachable!("invite retries once after a challenge")
    }

    fn wait_invite(&mut self, wire: &str, timeout: Duration) -> io::Result<Response> {
        let mut deadline = Instant::now() + timeout;
        let mut resend = Duration::from_millis(500);
        let mut next_send = Instant::now();
        let mut provisional = false;
        let mut cancel_wire = None;
        loop {
            let expired = Instant::now() >= deadline;
            let abort = self.cancel.is_requested();
            if expired || (abort && provisional && !self.cancelled) {
                if !provisional || self.cancelled {
                    self.cancel.check()?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "no final INVITE response",
                    ));
                }
                self.cancelled = true;
                let cancel = self.request(Request {
                    method: "CANCEL",
                    uri: &self.destination,
                    to: &self.to,
                    branch: &self.invite_branch,
                    sequence: self.sequence,
                    routes: &[],
                    body: "",
                    auth: None,
                });
                cancel_wire = Some(cancel);
                next_send = Instant::now();
                deadline = next_send + CLEANUP_TIMEOUT;
                resend = Duration::from_millis(500);
            }
            let sending = (!provisional && !abort) || cancel_wire.is_some();
            if sending && Instant::now() >= next_send {
                if let Some(cancel) = &cancel_wire {
                    self.tx("CANCEL", cancel)?;
                } else {
                    self.tx("INVITE", wire)?;
                }
                next_send = Instant::now() + resend;
                resend = (resend * 2).min(Duration::from_secs(4));
            }
            let until = if sending {
                next_send.min(deadline)
            } else {
                deadline
            };
            let Some(reply) =
                self.read_response(until.min(Instant::now() + Duration::from_millis(100)))?
            else {
                continue;
            };
            if reply.matches(&self.call_id, self.sequence, &self.invite_branch, "CANCEL")
                && reply.status >= 200
            {
                self.trace.record("in", "CANCEL", Some(reply.status));
                cancel_wire = None;
                continue;
            }
            if reply.matches(&self.call_id, self.sequence, &self.invite_branch, "INVITE") {
                self.trace.record("in", "INVITE", Some(reply.status));
                if reply.status >= 200 {
                    return Ok(reply);
                }
                provisional = true;
            } else {
                self.replay_rejected_ack(&reply)?;
            }
        }
    }

    fn read_response(&mut self, until: Instant) -> io::Result<Option<Response>> {
        let size = self.read_datagram(until)?;
        Ok(size.and_then(|size| Response::parse(&self.buffer[..size])))
    }

    fn read_datagram(&mut self, until: Instant) -> io::Result<Option<usize>> {
        let Some(timeout) = until
            .checked_duration_since(Instant::now())
            .filter(|value| !value.is_zero())
        else {
            return Ok(None);
        };
        let socket = &self.registration.socket;
        socket.set_read_timeout(Some(timeout))?;
        match socket.recv(&mut self.buffer) {
            Ok(size) => Ok(Some(size)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn replay_rejected_ack(&mut self, reply: &Response) -> io::Result<()> {
        if let Some((branch, sequence, ack)) = &self.prior_ack {
            if reply.status >= 300 && reply.matches(&self.call_id, *sequence, branch, "INVITE") {
                self.socket().send(ack.as_bytes())?;
                self.trace.record("out", "ACK", None);
            }
        }
        Ok(())
    }

    fn establish(&mut self, reply: &Response) -> io::Result<Dialog> {
        let to = reply
            .value("To")
            .or_else(|| reply.value("t"))
            .filter(|to| tag(to).is_some())
            .ok_or_else(|| invalid("SIP answer has no remote dialog tag"))?;
        let contact = reply
            .value("Contact")
            .or_else(|| reply.value("m"))
            .and_then(uri)
            .ok_or_else(|| invalid("SIP answer has no usable Contact URI"))?;
        let mut routes = reply
            .values("Record-Route")
            .flat_map(|line| line.split(','))
            .map(|route| route.trim().to_owned())
            .collect::<Vec<_>>();
        routes.reverse();
        let mut target = contact.to_owned();
        if let Some(first) = routes.first() {
            let first_uri = uri(first).ok_or_else(|| invalid("invalid Record-Route URI"))?;
            if !first_uri
                .split(';')
                .any(|word| word.eq_ignore_ascii_case("lr") || word.starts_with("lr="))
            {
                target = first_uri.to_owned();
                routes.remove(0);
                routes.push(format!("<{contact}>"));
            }
        }
        let ack_branch = branch()?;
        let ack = self.request(Request {
            method: "ACK",
            uri: &target,
            to,
            branch: &ack_branch,
            sequence: self.sequence,
            routes: &routes,
            body: "",
            auth: None,
        });
        self.tx("ACK", &ack)?;
        Ok(Dialog {
            to: to.to_owned(),
            target,
            routes,
            invite_seq: self.sequence,
            invite_ack: ack,
            remote_cleared: false,
            cancelled: self.cancelled,
            switch_reply: None,
        })
    }

    fn switch_to_t38(
        &mut self,
        dialog: &mut Dialog,
        audio: &UdpSocket,
        t38: &UdpSocket,
        tone: &mut CallingTone<'_>,
        session_id: u64,
    ) -> io::Result<sdp::Answer> {
        let endpoint = t38.local_addr()?;
        self.socket().set_nonblocking(true)?;
        let result = (|| {
            let deadline = Instant::now() + SWITCH_TIMEOUT;
            let mut due = Instant::now();
            let mut resend = Duration::from_millis(500);
            let mut resend_at = None;
            let mut discard = [0; 2048];
            while Instant::now() < deadline {
                self.cancel.check()?;
                for _ in 0..32 {
                    match self.registration.socket.recv(&mut self.buffer) {
                        Ok(size) => {
                            self.process_in_dialog(dialog, size, Some((endpoint, session_id)))?
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) =>
                        {
                            break
                        }
                        Err(error) => return Err(error),
                    }
                }
                if dialog.remote_cleared {
                    return Err(io::Error::other(
                        "SIP peer cleared the call before the T.38 switch",
                    ));
                }
                if let Some(reply) = &dialog.switch_reply {
                    if reply.acknowledged {
                        return Ok(reply.remote.clone());
                    }
                    let now = Instant::now();
                    if resend_at.is_some_and(|time| now >= time) {
                        self.socket().send(reply.response.as_bytes())?;
                        self.trace.record("out", "T.38 re-INVITE", Some(200));
                        resend = (resend * 2).min(Duration::from_secs(4));
                        resend_at = Some(now + resend);
                    } else if resend_at.is_none() {
                        resend_at = Some(now + resend);
                    }
                } else {
                    for _ in 0..32 {
                        match audio.recv(&mut discard) {
                            Ok(_) => {}
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                            Err(error) => return Err(error),
                        }
                    }
                    tone.step(audio)?;
                }
                due = (due + FRAME_TIME).max(Instant::now());
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "T.38 switch was not completed",
            ))
        })();
        let restore = self.socket().set_nonblocking(false);
        restore.and(result)
    }

    fn media<'modem>(
        &mut self,
        dialog: &mut Dialog,
        fax: &mut Fax<'modem>,
        socket: &UdpSocket,
        alternate: Option<T38Transition<'modem>>,
        expected_pages: u16,
        mut progress: impl FnMut(Progress),
    ) -> io::Result<()> {
        self.socket().set_nonblocking(true)?;
        let result = self.pump(
            dialog,
            fax,
            socket,
            alternate,
            expected_pages,
            &mut progress,
        );
        let restore = self.socket().set_nonblocking(false);
        result.and(restore)
    }

    fn pump<'modem>(
        &mut self,
        dialog: &mut Dialog,
        fax: &mut Fax<'modem>,
        audio: &UdpSocket,
        mut alternate: Option<T38Transition<'modem>>,
        expected_pages: u16,
        progress: &mut impl FnMut(Progress),
    ) -> io::Result<()> {
        let started = Instant::now();
        let mut page_deadline = started + MEDIA_PAGE_TIMEOUT;
        let stop = started + MEDIA_CALL_TIMEOUT;
        let mut due = Instant::now();
        // Keep transmitting for a short drain after the modem enters phase E.
        let mut drain = None;
        let mut pages_sent = 0;
        let mut last_negotiation = crate::media::RasterNegotiation::default();
        let mut active_packet = None;
        let mut pending_since = None;
        let mut resend_at = None;
        let mut resend = Duration::from_millis(500);
        loop {
            if drain.is_none() {
                self.cancel.check()?;
            }
            let offer = alternate
                .as_ref()
                .filter(|_| {
                    fax.status().raster.last_dcs.is_none() && fax.status().completion_code.is_none()
                })
                .map(|alt| alt.socket.local_addr().map(|addr| (addr, alt.session_id)))
                .transpose()?;
            for _ in 0..32 {
                match self.registration.socket.recv(&mut self.buffer) {
                    Ok(size) => self.process_in_dialog(dialog, size, offer)?,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) =>
                    {
                        break
                    }
                    Err(error) => return Err(error),
                }
            }
            let now = Instant::now();
            if !dialog.remote_cleared {
                if let (Some(transition), Some(reply)) = (alternate.as_mut(), &dialog.switch_reply)
                {
                    if reply.acknowledged {
                        transition.socket.connect(reply.remote.peer)?;
                        transition
                            .packet
                            .set_datagram_limit(reply.remote.max_datagram);
                        if !reply.remote.redundancy {
                            transition.packet.disable_redundancy();
                        }
                        let transition = alternate.take().expect("pending T.38 transition");
                        std::mem::replace(fax, transition.packet).add_counters_to(fax);
                        active_packet = Some(transition.socket);
                        progress(Progress::FaxTransport(Mode::T38));
                    } else {
                        let pending = *pending_since.get_or_insert(now);
                        if now.duration_since(pending) >= SWITCH_TIMEOUT {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "T.38 switch ACK was not received",
                            ));
                        }
                        let deadline = resend_at.get_or_insert(now + resend);
                        if now >= *deadline {
                            self.socket().send(reply.response.as_bytes())?;
                            self.trace.record("out", "T.38 re-INVITE", Some(200));
                            resend = (resend * 2).min(Duration::from_secs(4));
                            *deadline = now + resend;
                        }
                        due = (due + FRAME_TIME).max(now);
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                        continue;
                    }
                }
                fax.step(active_packet.as_ref().unwrap_or(audio))?;
            }
            if dialog.remote_cleared {
                // Tell T.30 that the transport ended so it can distinguish
                // a hangup during final disconnect from a dropped transfer.
                fax.finish();
            }
            let status = fax.status();
            let raster = status.raster;
            if let Some(dis) = raster
                .receiver_dis
                .filter(|_| raster.receiver_dis != last_negotiation.receiver_dis)
            {
                self.trace
                    .record_detail("in", "T.30 DIS", None, serde_json::to_string(&dis).ok());
            }
            if let Some(fallback) = raster
                .selected_fallback()
                .filter(|_| raster.selected_fallback() != last_negotiation.selected_fallback())
            {
                self.trace.record_detail(
                    "local",
                    "Raster fallback",
                    None,
                    Some(fallback.identifier().into()),
                );
                progress(Progress::FaxRasterFallback(fallback));
            }
            if let Some(mode) = raster
                .last_dcs
                .filter(|_| raster.last_dcs != last_negotiation.last_dcs)
            {
                self.trace
                    .record_detail("out", "T.30 DCS", None, Some(mode.label().into()));
            }
            if let Some(mode) = raster
                .accepted_by_cfr
                .filter(|_| raster.accepted_by_cfr != last_negotiation.accepted_by_cfr)
            {
                self.trace.record_detail(
                    "in",
                    "T.30 CFR",
                    None,
                    Some(format!("{}; ECM {:?}", mode.label(), raster.accepted_ecm)),
                );
                progress(Progress::FaxRasterAccepted(mode));
            }
            if let Some(ecm) = raster
                .accepted_ecm
                .filter(|_| raster.accepted_ecm != last_negotiation.accepted_ecm)
            {
                progress(Progress::FaxErrorCorrection(ecm));
            }
            if raster.ecm_partial_page_requests > last_negotiation.ecm_partial_page_requests {
                self.trace.record_detail(
                    "in",
                    "T.30 PPR",
                    None,
                    Some(raster.ecm_partial_page_requests.to_string()),
                );
            }
            last_negotiation = raster;
            if let Some(sent) = status.pages_sent.filter(|sent| *sent > pages_sent) {
                pages_sent = sent;
                page_deadline = now + MEDIA_PAGE_TIMEOUT;
                self.trace.record_detail(
                    "local",
                    "T.30 page counter",
                    None,
                    Some(format!("{sent}/{expected_pages}")),
                );
                progress(Progress::ModemPages {
                    sent,
                    total: expected_pages,
                });
            }
            if dialog.remote_cleared {
                return Ok(());
            }
            if drain.is_some_and(|deadline| now >= deadline) {
                return Ok(());
            }
            if now >= stop || now >= page_deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "fax media exceeded two hours or ran for ten minutes without a completed page",
                ));
            }
            if drain.is_none() && status.completion_code.is_some() {
                drain = Some(now + Duration::from_millis(500));
            }
            due = (due + FRAME_TIME).max(now);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    }

    fn process_in_dialog(
        &mut self,
        dialog: &mut Dialog,
        size: usize,
        switch: Option<(SocketAddr, u64)>,
    ) -> io::Result<()> {
        if let Some(reply) = Response::parse(&self.buffer[..size]) {
            if (200..300).contains(&reply.status)
                && reply.matches(
                    &self.call_id,
                    dialog.invite_seq,
                    &self.invite_branch,
                    "INVITE",
                )
            {
                if reply.value("To").or_else(|| reply.value("t")).and_then(tag) == tag(&dialog.to) {
                    self.tx("ACK", &dialog.invite_ack)?;
                } else {
                    // A forked 2xx creates a separate dialog. ACK and clear it
                    // without connecting that dialog's SDP to the modem.
                    let selected = self.sequence;
                    self.sequence = dialog.invite_seq;
                    let fork = self.establish(&reply);
                    self.sequence = selected;
                    if let Ok(fork) = fork {
                        let wire = self.request(Request {
                            method: "BYE",
                            uri: &fork.target,
                            to: &fork.to,
                            branch: &branch()?,
                            sequence: fork.invite_seq + 1,
                            routes: &fork.routes,
                            body: "",
                            auth: None,
                        });
                        self.tx("BYE", &wire)?;
                    }
                }
            } else {
                self.replay_rejected_ack(&reply)?;
            }
            return Ok(());
        }

        let Some((start, headers, body)) = parse_message(&self.buffer[..size]) else {
            return Ok(());
        };
        let mut line = start.split_ascii_whitespace();
        let Some(method) = line.next() else {
            return Ok(());
        };
        if line.next().is_none() || line.next() != Some("SIP/2.0") || line.next().is_some() {
            return Ok(());
        }
        let value = |name: &str, compact: &str| {
            headers
                .iter()
                .find(|(field, _)| field == name || field == compact)
                .map(|(_, value)| value.as_str())
        };
        let request_to = value("to", "t");
        let request_from = value("from", "f");
        let id = value("call-id", "i");
        let cseq = value("cseq", "");
        if id != Some(self.call_id.as_str())
            || request_to.and_then(tag) != tag(&self.from)
            || request_from.and_then(tag) != tag(&dialog.to)
            || cseq.is_none_or(|value| value.split_ascii_whitespace().nth(1) != Some(method))
        {
            return Ok(());
        }
        let Some(sequence) =
            cseq.and_then(|value| value.split_ascii_whitespace().next()?.parse::<u32>().ok())
        else {
            return Ok(());
        };
        if method == "ACK" {
            if let Some(reply) = &mut dialog.switch_reply {
                if reply.sequence == sequence && !reply.acknowledged {
                    reply.acknowledged = true;
                    self.trace.record("in", "ACK", None);
                }
            }
            return Ok(());
        }
        let branch = value("via", "v").and_then(|via| parameter(via.split(',').next()?, "branch"));
        if method == "INVITE" {
            if let (Some(reply), Some(branch)) = (&dialog.switch_reply, branch) {
                if reply.sequence == sequence && reply.branch == branch {
                    self.socket().send(reply.response.as_bytes())?;
                    self.trace.record("out", "T.38 re-INVITE", Some(200));
                    return Ok(());
                }
            }
        }
        let offered_t38 =
            method == "INVITE" && body.lines().any(|line| line.starts_with("m=image "));
        let mut rejection = None;
        let negotiated = match (method, switch, branch) {
            ("INVITE", Some((local, id)), Some(branch))
                if dialog.switch_reply.is_none()
                    && offered_t38
                    && value("content-type", "c").is_some_and(|value| {
                        value
                            .split(';')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .eq_ignore_ascii_case("application/sdp")
                    }) =>
            {
                match sdp::switch_answer(body, local, id) {
                    Ok((remote, answer)) => Some((branch, remote, answer)),
                    Err(error) => {
                        rejection = Some(error.to_string());
                        None
                    }
                }
            }
            _ => None,
        };
        let (method, status, reason) = match method {
            "BYE" => ("BYE", 200, "OK"),
            "OPTIONS" => ("OPTIONS", 200, "OK"),
            "INVITE" if negotiated.is_some() => ("T.38 re-INVITE", 200, "OK"),
            "INVITE" if offered_t38 => ("T.38 re-INVITE", 488, "Not Acceptable Here"),
            "INVITE" => ("re-INVITE", 488, "Not Acceptable Here"),
            _ => return Ok(()),
        };
        let mut reply = format!("SIP/2.0 {status} {reason}\r\n");
        for (name, value) in &headers {
            if name == "via" || name == "v" {
                reply.push_str(&format!("Via: {value}\r\n"));
            }
        }
        reply.push_str(&format!(
            "To: {}\r\nFrom: {}\r\nCall-ID: {}\r\nCSeq: {}\r\n",
            request_to.unwrap(),
            request_from.unwrap(),
            self.call_id,
            cseq.unwrap(),
        ));
        if let Some((branch, remote, body)) = negotiated {
            reply.push_str(&format!(
                "Contact: <{}>\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{body}",
                self.registration.contact, body.len(),
            ));
            dialog.switch_reply = Some(SwitchReply {
                sequence,
                branch: branch.to_owned(),
                response: reply.clone(),
                remote,
                acknowledged: false,
            });
        } else {
            reply.push_str("Content-Length: 0\r\n\r\n");
        }
        self.trace.record("in", method, None);
        self.socket().send(reply.as_bytes())?;
        self.trace
            .record_detail("out", method, Some(status), rejection);
        if method == "BYE" {
            dialog.remote_cleared = true;
        }
        Ok(())
    }

    fn terminate(&mut self, dialog: &mut Dialog) -> io::Result<()> {
        self.sequence += 1;
        let branch = branch()?;
        let wire = self.request(Request {
            method: "BYE",
            uri: &dialog.target,
            to: &dialog.to,
            branch: &branch,
            sequence: self.sequence,
            routes: &dialog.routes,
            body: "",
            auth: None,
        });
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        let mut resend = Duration::from_millis(500);
        while Instant::now() < deadline {
            self.tx("BYE", &wire)?;
            let next = deadline.min(Instant::now() + resend);
            while Instant::now() < next {
                let Some(size) = self.read_datagram(next)? else {
                    continue;
                };
                if let Some(reply) = Response::parse(&self.buffer[..size]) {
                    if reply.status >= 200
                        && reply.matches(&self.call_id, self.sequence, &branch, "BYE")
                    {
                        self.trace.record("in", "BYE", Some(reply.status));
                        return if (200..300).contains(&reply.status) || reply.status == 481 {
                            Ok(())
                        } else {
                            Err(status_error("BYE", reply.status))
                        };
                    }
                }
                self.process_in_dialog(dialog, size, None)?;
                if dialog.remote_cleared {
                    return Ok(());
                }
            }
            resend = (resend * 2).min(Duration::from_secs(4));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "SIP peer did not confirm BYE",
        ))
    }
}

fn branch() -> io::Result<String> {
    Ok(format!("z9hG4bK{}", random_hex::<12>()?))
}

fn tag(header: &str) -> Option<&str> {
    parameter(
        header.split_once('>').map_or(header, |(_, params)| params),
        "tag",
    )
    .filter(|tag| !tag.is_empty())
}

fn uri(header: &str) -> Option<&str> {
    let value = if let Some((_, value)) = header.split_once('<') {
        value.split_once('>')?.0
    } else {
        header.trim()
    };
    (value.starts_with("sip:") && !value.contains(char::is_whitespace) && !value.contains(','))
        .then_some(value)
}

#[cfg(test)]
mod tests;
