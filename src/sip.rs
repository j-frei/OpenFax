//! UDP SIP registration with Digest authentication for a local registrar.

mod call;
mod digest;
mod sdp;

pub(crate) use call::send_fax_with_engine;
pub use call::{send_fax, CallOptions, SipEvent, SipFaxResult};

use digest::Challenge;
pub use digest::DigestAlgorithm;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 5060;
const DEFAULT_EXPIRY: u32 = 300;
const MAX_EXPIRY: u32 = 3600;
const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(8);
const FIRST_RETRANSMIT: Duration = Duration::from_millis(500);
const MAX_RETRANSMIT: Duration = Duration::from_secs(4);

/// Parse the numeric registrar address used by the CLI and desktop.
pub fn parse_registrar(value: &str) -> Option<SocketAddr> {
    let value = value.trim();
    value
        .parse::<SocketAddr>()
        .or_else(|_| {
            value
                .parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        })
        .ok()
        .filter(|address| address.port() != 0)
}

/// A temporary, uniquely addressed UDP contact. Remove it with `unregister`.
struct Registration {
    socket: UdpSocket,
    uri: String,
    address_of_record: String,
    username: String,
    contact: String,
    from_tag: String,
    call_id: String,
    sequence: u32,
    challenge: Option<Challenge>,
}

#[derive(Debug)]
pub struct RegistrationCheck {
    pub registrar: SocketAddr,
    pub algorithm: DigestAlgorithm,
    pub expiry_seconds: u32,
}

/// Verify an authenticated registration and remove only the contact created here.
pub fn check_registration(
    registrar: SocketAddr,
    username: &str,
    password: &str,
) -> io::Result<RegistrationCheck> {
    let (session, check) = register(registrar, username, password)?;
    session.unregister(password)?;
    Ok(check)
}

fn register(
    registrar: SocketAddr,
    username: &str,
    password: &str,
) -> io::Result<(Registration, RegistrationCheck)> {
    let mut session = Registration::new(registrar, username)?;
    let mut response = session.send_register(DEFAULT_EXPIRY, None)?;
    if response.status == 200 {
        session.unregister(password)?;
        return Err(invalid(
            "registrar accepted the contact without authentication",
        ));
    }
    if !matches!(response.status, 401 | 407) {
        return Err(status_error("initial REGISTER", response.status));
    }
    session.challenge = Some(Challenge::from_response(&response)?);
    let mut requested = DEFAULT_EXPIRY;
    response = session.authenticated_register(requested, password)?;
    if response.status == 423 {
        requested = response
            .value("Min-Expires")
            .and_then(|value| value.parse().ok())
            .filter(|n| *n > requested && *n <= MAX_EXPIRY)
            .ok_or_else(|| invalid("registrar requested an unsupported registration lifetime"))?;
        response = session.authenticated_register(requested, password)?;
    }
    if response.status != 200 {
        return Err(status_error("authenticated REGISTER", response.status));
    }

    let algorithm = session
        .challenge
        .as_ref()
        .expect("authenticated challenge")
        .algorithm;
    let expiry = response
        .binding(&session.contact)
        .and_then(|parameters| {
            parameter(parameters, "expires")
                .or_else(|| response.value("Expires"))
                .map_or(Some(requested), |value| value.parse().ok())
        })
        .filter(|seconds| *seconds > 0);
    let Some(expiry_seconds) = expiry else {
        session.unregister(password)?;
        return Err(invalid(
            "REGISTER reply did not confirm the temporary contact",
        ));
    };
    Ok((
        session,
        RegistrationCheck {
            registrar,
            algorithm,
            expiry_seconds,
        },
    ))
}

impl Registration {
    fn new(registrar: SocketAddr, username: &str) -> io::Result<Self> {
        if username.is_empty()
            || username.len() > 128
            || !username
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.+!~*'()".contains(&c))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid SIP username",
            ));
        }
        let any: IpAddr = match registrar {
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0))?;
        socket.connect(registrar)?;
        socket.set_write_timeout(Some(FIRST_RETRANSMIT))?;
        let local = socket.local_addr()?;
        let host = match registrar.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        let uri = if registrar.port() == DEFAULT_PORT {
            format!("sip:{host}")
        } else {
            format!("sip:{registrar}")
        };
        Ok(Self {
            socket,
            uri,
            address_of_record: format!("sip:{username}@{host}"),
            username: username.to_owned(),
            contact: format!("sip:{username}@{local}"),
            from_tag: random_hex::<12>()?,
            call_id: format!("{}@{}", random_hex::<16>()?, local.ip()),
            sequence: 0,
            challenge: None,
        })
    }

    fn send_register(&mut self, expiry: u32, authorization: Option<&str>) -> io::Result<Response> {
        self.sequence += 1;
        let branch = format!("z9hG4bK{}", random_hex::<12>()?);
        let local = self.socket.local_addr()?;
        let mut request = format!(
            "REGISTER {uri} SIP/2.0\r\nVia: SIP/2.0/UDP {local};branch={branch};rport\r\nMax-Forwards: 70\r\nFrom: <{aor}>;tag={tag}\r\nTo: <{aor}>\r\nCall-ID: {call_id}\r\nCSeq: {sequence} REGISTER\r\nContact: <{contact}>;expires={expiry}\r\nExpires: {expiry}\r\nUser-Agent: OpenFax\r\n",
            uri = self.uri, aor = self.address_of_record, tag = self.from_tag,
            call_id = self.call_id, sequence = self.sequence, contact = self.contact,
        );
        if let Some(authorization) = authorization {
            request.push_str(authorization);
            request.push_str("\r\n");
        }
        request.push_str("Content-Length: 0\r\n\r\n");

        let deadline = Instant::now() + TRANSACTION_TIMEOUT;
        let mut retransmit = FIRST_RETRANSMIT;
        let mut datagram = vec![0; 65_535];
        while Instant::now() < deadline {
            self.socket.send(request.as_bytes())?;
            let wait_until = deadline.min(Instant::now() + retransmit);
            while let Some(remaining) = wait_until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            {
                self.socket.set_read_timeout(Some(remaining))?;
                let size = match self.socket.recv(&mut datagram) {
                    Ok(size) => size,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        break
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                };
                if let Some(response) = Response::parse(&datagram[..size]) {
                    if response.status >= 200
                        && response.matches(&self.call_id, self.sequence, &branch, "REGISTER")
                    {
                        return Ok(response);
                    }
                }
            }
            retransmit = (retransmit * 2).min(MAX_RETRANSMIT);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "no matching final SIP REGISTER response",
        ))
    }

    fn authenticated_register(&mut self, expiry: u32, password: &str) -> io::Result<Response> {
        let auth = self
            .challenge
            .as_mut()
            .map(|challenge| challenge.header(&self.username, password, "REGISTER", &self.uri))
            .transpose()?;
        self.send_register(expiry, auth.as_deref())
    }

    fn unregister(mut self, password: &str) -> io::Result<()> {
        let mut response = self.authenticated_register(0, password)?;
        if matches!(response.status, 401 | 407) {
            self.challenge = Some(Challenge::from_response(&response)?);
            response = self.authenticated_register(0, password)?;
        }
        if response.status != 200 {
            return Err(status_error("contact removal REGISTER", response.status));
        }
        if response.binding(&self.contact).is_some() {
            return Err(invalid("temporary contact remains listed after removal"));
        }
        Ok(())
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let (start, headers, body) = parse_message(bytes)?;
        let mut status_line = start.split_ascii_whitespace();
        if status_line.next()? != "SIP/2.0" {
            return None;
        }
        let status: u16 = status_line.next()?.parse().ok()?;
        if !(100..700).contains(&status) {
            return None;
        }
        Some(Self {
            status,
            headers,
            body: body.to_owned(),
        })
    }

    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter_map(move |(key, value)| {
            key.eq_ignore_ascii_case(name).then_some(value.as_str())
        })
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value.as_str()))
    }

    fn matches(&self, call_id: &str, sequence: u32, branch: &str, method: &str) -> bool {
        let cseq = self.value("CSeq").map(str::split_ascii_whitespace);
        let Some(mut cseq) = cseq else { return false };
        if cseq.next().and_then(|n| n.parse().ok()) != Some(sequence)
            || cseq.next() != Some(method)
            || cseq.next().is_some()
        {
            return false;
        }
        let via = self.value("Via").or_else(|| self.value("v"));
        self.value("Call-ID").or_else(|| self.value("i")) == Some(call_id)
            && via.and_then(|value| parameter(value.split(',').next()?, "branch")) == Some(branch)
    }

    fn binding(&self, contact: &str) -> Option<&str> {
        self.values("Contact")
            .chain(self.values("m"))
            .flat_map(|value| value.split(','))
            .find_map(|entry| {
                let (address, parameters) = if let Some((_, name_addr)) = entry.split_once('<') {
                    name_addr.split_once('>')?
                } else {
                    entry.trim().split_once(';').unwrap_or((entry.trim(), ""))
                };
                (address.trim() == contact).then_some(parameters)
            })
    }
}

type Headers = Vec<(String, String)>;

fn parse_message(bytes: &[u8]) -> Option<(&str, Headers, &str)> {
    let (head, body) = std::str::from_utf8(bytes).ok()?.split_once("\r\n\r\n")?;
    let mut lines = head.split("\r\n");
    let start = lines.next()?;
    let mut headers: Headers = Vec::new();
    let mut content_length = None;
    if head
        .bytes()
        .any(|byte| byte < 32 && !matches!(byte, b'\r' | b'\n' | b'\t'))
    {
        return None;
    }
    for line in lines {
        if line.contains(['\r', '\n']) {
            return None;
        }
        if line.starts_with([' ', '\t']) {
            let (_, previous) = headers.last_mut()?;
            previous.push(' ');
            previous.push_str(line.trim());
        } else {
            let (name, value) = line.split_once(':')?;
            let name = name.trim().to_ascii_lowercase();
            headers.push((name, value.trim().to_owned()));
        }
    }
    for (name, value) in &headers {
        if (name == "content-length" || name == "l")
            && content_length
                .replace(value.parse::<usize>().ok()?)
                .is_some()
        {
            return None;
        }
    }
    let body = body.get(..content_length.unwrap_or(body.len()))?;
    Some((start, headers, body))
}

fn parameter<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    input.split(';').find_map(|field| {
        let (key, value) = field.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then_some(value.trim())
    })
}

fn random_hex<const SIZE: usize>() -> io::Result<String> {
    let mut bytes = [0; SIZE];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS random generator unavailable"))?;
    Ok(crate::hex(&bytes))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn status_error(operation: &str, status: u16) -> io::Error {
    io::Error::other(format!("{operation} returned SIP {status}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(socket: &UdpSocket) -> (String, SocketAddr) {
        let mut data = [0; 4096];
        let (size, peer) = socket.recv_from(&mut data).unwrap();
        (String::from_utf8(data[..size].to_vec()).unwrap(), peer)
    }

    fn field<'a>(request: &'a str, name: &str) -> &'a str {
        request
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap()
            .trim()
    }

    fn reply(socket: &UdpSocket, peer: SocketAddr, request: &str, status: &str, extra: &str) {
        let via = field(request, "Via:");
        let call = field(request, "Call-ID:");
        let sequence = field(request, "CSeq:");
        let text = format!("SIP/2.0 {status}\r\nv: {via}\r\ni: {call}\r\nCSeq: {sequence}\r\n{extra}Content-Length: 0\r\n\r\n");
        socket.send_to(text.as_bytes(), peer).unwrap();
    }

    #[test]
    fn authenticates_retransmits_and_removes_only_its_own_contact() {
        let registrar = UdpSocket::bind("127.0.0.1:0").unwrap();
        registrar
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let local = registrar.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (initial, peer) = request(&registrar);
            assert!(initial.starts_with(&format!("REGISTER sip:{local} SIP/2.0\r\n")));
            assert!(!initial.contains("Authorization:"));
            let (resent, same_peer) = request(&registrar);
            assert_eq!((resent, same_peer), (initial.clone(), peer));
            reply(&registrar, peer, &initial, "401 Unauthorized", "WWW-Authenticate: Digest realm=\"test\", nonce=\"initial\", algorithm=SHA-256,\r\n qop=\"auth\"\r\n");

            let (auth, _) = request(&registrar);
            assert_eq!(field(&auth, "CSeq:"), "2 REGISTER");
            assert!(field(&auth, "Authorization:").contains("algorithm=SHA-256"));
            assert!(field(&auth, "Authorization:").contains("nc=00000001"));
            assert!(!auth.contains("mock-password"));
            reply(
                &registrar,
                peer,
                &auth,
                "423 Interval Too Brief",
                "Min-Expires: 600\r\n",
            );

            let (retry, _) = request(&registrar);
            assert_eq!(field(&retry, "Expires:"), "600");
            assert!(field(&retry, "Authorization:").contains("nc=00000002"));
            let contact = field(&retry, "Contact:").split_once(';').unwrap().0;
            reply(
                &registrar,
                peer,
                &retry,
                "200 OK",
                &format!("m: <sip:other@127.0.0.1:9999>;expires=600, {contact};expires=540\r\n"),
            );

            let (release, _) = request(&registrar);
            assert_eq!(field(&release, "Contact:"), format!("{contact};expires=0"));
            assert_eq!(field(&release, "Expires:"), "0");
            reply(
                &registrar,
                peer,
                &release,
                "200 OK",
                "Contact: <sip:other@127.0.0.1:9999>;expires=600\r\n",
            );
        });
        let result = check_registration(local, "fax-user", "mock-password").unwrap();
        assert_eq!(result.algorithm, DigestAlgorithm::Sha256);
        assert_eq!(result.expiry_seconds, 540);
        server.join().unwrap();
    }
}
