//! The SDP profiles supported by the local SIP fax sender.

use super::invalid;
use crate::media::Mode;
use std::io;
use std::net::{IpAddr, SocketAddr};

pub(super) const MAX_DATAGRAM: usize = 1200;

#[derive(Clone, Debug)]
pub(super) struct Answer {
    pub(super) peer: SocketAddr,
    pub(super) max_datagram: usize,
    pub(super) redundancy: bool,
}

pub(super) fn offer(endpoint: SocketAddr, id: u64, mode: Mode) -> String {
    let ip = endpoint.ip();
    let address_type = if ip.is_ipv4() { "IP4" } else { "IP6" };
    let port = endpoint.port();
    let mut body = format!(
        "v=0\r\no=- {id} {id} IN {address_type} {ip}\r\ns=OpenFax\r\nc=IN {address_type} {ip}\r\nt=0 0\r\n"
    );
    let media = match mode {
        Mode::G711 | Mode::T38Switch | Mode::Auto => format!("m=audio {port} RTP/AVP 8\r\na=rtpmap:8 PCMA/8000\r\na=ptime:20\r\n"),
        Mode::T38 => format!(
            "m=image {port} udptl t38\r\na=T38FaxVersion:0\r\na=T38MaxBitRate:14400\r\na=T38FaxRateManagement:transferredTCF\r\na=T38FaxMaxDatagram:{MAX_DATAGRAM}\r\na=T38FaxUdpEC:t38UDPRedundancy\r\n"
        ),
    };
    body.push_str(&media);
    body.push_str("a=sendrecv\r\n");
    body
}

pub(super) fn answer(sdp: &str, mode: Mode) -> io::Result<Answer> {
    let mut global_ip = None;
    let mut media_ip = None;
    let mut global_direction = "sendrecv";
    let mut direction = None;
    let mut port = None;
    let mut in_media = false;
    let mut max_datagram = 150; // T.38 Annex H.2.2.1 default for UDPTL.
    let mut redundancy = true;
    let mut max_ifp = None;
    let mut lines = sdp.lines();
    if lines.next() != Some("v=0") {
        return Err(invalid("unsupported SDP version"));
    }
    for line in lines {
        if let Some(description) = line.strip_prefix("m=") {
            if in_media {
                return Err(invalid("SDP answer added an unoffered media stream"));
            }
            in_media = true;
            let mut values = description.split_ascii_whitespace();
            let expected = match mode {
                Mode::G711 | Mode::T38Switch | Mode::Auto => ("audio", "RTP/AVP", "8"),
                Mode::T38 => ("image", "udptl", "t38"),
            };
            let kind = values.next();
            port = values
                .next()
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port != 0);
            let transport = values.next();
            if kind != Some(expected.0)
                || !transport.is_some_and(|value| value.eq_ignore_ascii_case(expected.1))
                || !values
                    .next()
                    .is_some_and(|value| value.eq_ignore_ascii_case(expected.2))
                || values.next().is_some()
                || port.is_none()
            {
                return Err(invalid("SIP peer did not accept the offered fax media"));
            }
        } else if let Some(connection) = line.strip_prefix("c=") {
            let address = connection_address(connection)?;
            let field = if in_media {
                &mut media_ip
            } else {
                &mut global_ip
            };
            if field.replace(address).is_some() {
                return Err(invalid("multiple SDP connection addresses"));
            }
        } else if let Some(value) = line.strip_prefix("a=") {
            if matches!(value, "sendrecv" | "sendonly" | "recvonly" | "inactive") {
                if in_media {
                    direction = Some(value);
                } else {
                    global_direction = value;
                }
            }
            if !in_media {
                continue;
            }
            match mode {
                Mode::G711 | Mode::T38Switch | Mode::Auto => {
                    if value
                        .strip_prefix("ptime:")
                        .is_some_and(|ptime| ptime != "20")
                        || value.strip_prefix("rtpmap:8 ").is_some_and(|map| {
                            !map.eq_ignore_ascii_case("PCMA/8000")
                                && !map.eq_ignore_ascii_case("PCMA/8000/1")
                        })
                    {
                        return Err(invalid("unsupported G.711 encoding or packet duration"));
                    }
                }
                Mode::T38 => {
                    let Some((name, setting)) = value.split_once(':') else {
                        continue;
                    };
                    match name.to_ascii_lowercase().as_str() {
                        "t38faxversion" if setting != "0" => {
                            return Err(invalid("unsupported T.38 version"))
                        }
                        "t38maxbitrate" if setting != "14400" => {
                            return Err(invalid("unsupported T.38 bit rate"))
                        }
                        "t38faxratemanagement"
                            if !setting.eq_ignore_ascii_case("transferredTCF") =>
                        {
                            return Err(invalid("unsupported T.38 rate management"));
                        }
                        "t38faxmaxdatagram" => {
                            max_datagram = setting
                                .parse::<usize>()
                                .ok()
                                .filter(|n| *n >= 64)
                                .ok_or_else(|| invalid("invalid maximum T.38 datagram size"))?
                                .min(MAX_DATAGRAM);
                        }
                        "t38faxudpec" if setting.eq_ignore_ascii_case("t38UDPNoEC") => {
                            redundancy = false
                        }
                        "t38faxudpec" if !setting.eq_ignore_ascii_case("t38UDPRedundancy") => {
                            return Err(invalid("unsupported T.38 error recovery scheme"));
                        }
                        "t38faxmaxifp" => {
                            let limit = setting
                                .parse::<usize>()
                                .ok()
                                .filter(|value| *value > 0)
                                .ok_or_else(|| invalid("invalid T.38 IFP limit"))?;
                            max_ifp = Some(limit);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if let Some(limit) = max_ifp {
        // Limit the whole packet enough to enforce the maximum primary IFP.
        // For this supported range, the open-type length uses one or two bytes.
        let overhead = if limit < 128 { 5 } else { 6 };
        max_datagram = max_datagram.min(limit.saturating_add(overhead));
        if max_datagram < 64 {
            return Err(invalid("T.38 IFP limit is below this sender's minimum"));
        }
    }
    if direction.unwrap_or(global_direction) != "sendrecv" {
        return Err(invalid("SIP peer did not offer bidirectional media"));
    }
    let port = port.ok_or_else(|| invalid("SDP answer has no accepted media"))?;
    let ip = media_ip
        .or(global_ip)
        .ok_or_else(|| invalid("SDP answer has no media address"))?;
    Ok(Answer {
        peer: SocketAddr::new(ip, port),
        max_datagram,
        redundancy,
    })
}

/// Match an incoming T.38 re-offer. Retain a rejected audio m-line, if present,
/// so the answer has the same order and number of media descriptions.
pub(super) fn switch_answer(
    remote: &str,
    local: SocketAddr,
    id: u64,
) -> io::Result<(Answer, String)> {
    let mut fax_sdp = String::new();
    let mut rejected = None;
    let mut in_rejected = false;
    let mut started_image = false;
    for line in remote.lines() {
        if let Some(m) = line.strip_prefix("m=") {
            let mut fields = m.split_ascii_whitespace();
            match (fields.next(), fields.next()) {
                (Some("audio"), Some(port))
                    if rejected.is_none() && port.parse::<u16>().is_ok() =>
                {
                    in_rejected = true;
                    let fields: Vec<_> = fields.collect();
                    if fields.len() < 2 {
                        return Err(invalid("invalid audio media line in T.38 offer"));
                    }
                    rejected = Some((!started_image, format!("m=audio 0 {}", fields.join(" "))));
                    continue;
                }
                (Some("image"), Some(_)) if !started_image => {
                    started_image = true;
                    in_rejected = false;
                }
                _ => return Err(invalid("unsupported media layout in T.38 re-INVITE")),
            }
        }
        if !in_rejected {
            // This endpoint answers with version 0 and redundancy when a peer
            // offers a newer version or either redundancy/FEC.
            let normalized = if started_image {
                line.split_once(':')
                    .and_then(|(name, value)| {
                        if name.eq_ignore_ascii_case("a=T38FaxVersion")
                            && value.parse::<u8>().is_ok()
                        {
                            Some("a=T38FaxVersion:0")
                        } else if name.eq_ignore_ascii_case("a=T38FaxUdpEC")
                            && value.eq_ignore_ascii_case("t38UDPFEC")
                        {
                            Some("a=T38FaxUdpEC:t38UDPRedundancy")
                        } else {
                            None
                        }
                    })
                    .unwrap_or(line)
            } else {
                line
            };
            fax_sdp.push_str(normalized);
            fax_sdp.push_str("\r\n");
        }
    }
    let destination = answer(&fax_sdp, Mode::T38)?;
    let mut local_sdp = offer(local, id, Mode::T38);
    if !destination.redundancy {
        local_sdp = local_sdp.replace("t38UDPRedundancy", "t38UDPNoEC");
    }
    if let Some((first, audio)) = rejected {
        let pos = if first {
            local_sdp.find("m=image ").expect("T.38 media line")
        } else {
            local_sdp.len()
        };
        local_sdp.insert_str(pos, &format!("{audio}\r\n"));
    }
    Ok((destination, local_sdp))
}

fn connection_address(value: &str) -> io::Result<IpAddr> {
    let mut fields = value.split_ascii_whitespace();
    let net = fields.next();
    let kind = fields.next();
    let address = fields.next().and_then(|s| s.parse::<IpAddr>().ok());
    let address = address.ok_or_else(|| invalid("invalid SDP media address"))?;
    if net != Some("IN")
        || kind != Some(if address.is_ipv4() { "IP4" } else { "IP6" })
        || fields.next().is_some()
        || address.is_unspecified()
        || address.is_multicast()
        || address == IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
    {
        return Err(invalid("unsupported SDP media address"));
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_explicit_mode_and_honors_peer_datagram_limit() {
        let peer = "192.0.2.1:4000".parse().unwrap();
        let audio = offer(peer, 123, Mode::G711);
        assert_eq!(answer(&audio, Mode::G711).unwrap().peer, peer);
        assert!(answer(&audio, Mode::T38).is_err());
        assert!(answer(&audio.replace("ptime:20", "ptime:30"), Mode::G711).is_err());

        let t38 = offer(peer, 456, Mode::T38).replace("Datagram:1200", "Datagram:420");
        let answer = answer(&t38, Mode::T38).unwrap();
        assert_eq!(answer.peer, peer);
        assert_eq!(answer.max_datagram, 420);
        assert!(answer.redundancy);
    }
}
