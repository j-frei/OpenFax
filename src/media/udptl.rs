//! The aligned-PER UDPTL redundancy form from ITU-T T.38.

use std::collections::VecDeque;
use std::io;

const SECONDARIES: usize = 3;
const MAX_RX_SECONDARIES: usize = 32;
const MAX_LENGTH: usize = 16383;

#[derive(Default)]
pub(super) struct Sender {
    history: VecDeque<Vec<u8>>,
    disabled: bool,
}

impl Sender {
    pub(super) fn disable_redundancy(&mut self) {
        self.disabled = true;
        self.history.clear();
    }

    pub(super) fn packet(
        &mut self,
        sequence: u16,
        primary: &[u8],
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        if primary.is_empty() || primary.len() > MAX_LENGTH {
            return Err(invalid("unsupported UDPTL primary length"));
        }
        let mut out = sequence.to_be_bytes().to_vec();
        push_ifp(&mut out, primary);
        out.push(0); // Redundancy CHOICE, octet aligned.
        let count_at = out.len();
        out.push(0);
        if out.len() > limit {
            return Err(invalid("UDPTL primary exceeds the datagram limit"));
        }
        let mut count = 0;
        for previous in &self.history {
            if out.len() + length_width(previous.len()) + previous.len() > limit {
                break;
            }
            push_ifp(&mut out, previous);
            count += 1;
        }
        out[count_at] = count;
        if !self.disabled {
            self.history.push_front(primary.to_vec());
            self.history.truncate(SECONDARIES);
        }
        Ok(out)
    }
}

fn length_width(size: usize) -> usize {
    if size < 128 {
        1
    } else {
        2
    }
}

fn push_ifp(bytes: &mut Vec<u8>, ifp: &[u8]) {
    if ifp.len() < 128 {
        bytes.push(ifp.len() as u8);
    } else {
        bytes.extend((0x8000 | ifp.len() as u16).to_be_bytes());
    }
    bytes.extend(ifp);
}

fn length(input: &mut &[u8]) -> io::Result<usize> {
    let (&first, rest) = input
        .split_first()
        .ok_or_else(|| invalid("missing UDPTL length determinant"))?;
    *input = rest;
    if first < 128 {
        return Ok(usize::from(first));
    }
    if first >= 192 {
        return Err(invalid("fragmented UDPTL PER length unsupported"));
    }
    let (&last, rest) = input
        .split_first()
        .ok_or_else(|| invalid("truncated UDPTL length determinant"))?;
    *input = rest;
    Ok(usize::from(u16::from_be_bytes([first & 0x3f, last])))
}

fn read_ifp<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let size = length(input)?;
    let (payload, rest) = input
        .split_at_checked(size)
        .ok_or_else(|| invalid("truncated UDPTL IFP payload"))?;
    *input = rest;
    Ok(payload)
}

#[derive(Default)]
pub(super) struct Receiver {
    next: Option<u16>,
}

impl Receiver {
    pub(super) fn receive<'a>(&mut self, packet: &'a [u8]) -> io::Result<Vec<(u16, &'a [u8])>> {
        let (prefix, mut rest) = packet
            .split_at_checked(2)
            .ok_or_else(|| invalid("short UDPTL header"))?;
        let sequence = u16::from_be_bytes(prefix.try_into().unwrap());
        let primary = read_ifp(&mut rest)?;
        if primary.is_empty() || rest.first() != Some(&0) {
            return Err(invalid(
                "unsupported UDPTL error recovery format or empty primary",
            ));
        }
        rest = &rest[1..];
        let count = length(&mut rest)?;
        if count > MAX_RX_SECONDARIES {
            return Err(invalid("too many UDPTL secondary packets"));
        }
        let mut candidates = Vec::with_capacity(count + 1);
        candidates.push((sequence, primary));
        for index in 1..=count {
            candidates.push((sequence.wrapping_sub(index as u16), read_ifp(&mut rest)?));
        }
        if !rest.is_empty() {
            return Err(invalid("trailing UDPTL data"));
        }
        candidates.reverse();
        let mut recovered = Vec::new();
        for (sequence, payload) in candidates {
            if !payload.is_empty()
                && self
                    .next
                    .is_none_or(|next| sequence.wrapping_sub(next) < 0x8000)
            {
                self.next = Some(sequence.wrapping_add(1));
                recovered.push((sequence, payload));
            }
        }
        Ok(recovered)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_a_missing_ifp_across_wrap_and_ignores_duplicates() {
        let mut tx = Sender::default();
        let mut rx = Receiver::default();
        let first = tx.packet(65534, b"a", 100).unwrap();
        assert_eq!(first, b"\xff\xfe\x01a\x00\x00");
        assert_eq!(rx.receive(&first).unwrap(), [(65534, &b"a"[..])]);
        let _dropped = tx.packet(65535, b"b", 100).unwrap();
        let last = tx.packet(0, b"c", 100).unwrap();
        assert_eq!(last, b"\x00\x00\x01c\x00\x02\x01b\x01a");
        assert_eq!(
            rx.receive(&last).unwrap(),
            [(65535, &b"b"[..]), (0, &b"c"[..])]
        );
        assert!(rx.receive(&last).unwrap().is_empty());
    }

    #[test]
    fn checks_datagram_size_and_unconstrained_length_without_mutating_on_error() {
        let mut tx = Sender::default();
        let mut rx = Receiver::default();
        let ifp = [0xaa; 128];
        assert!(tx.packet(1, &ifp, 90).is_err());
        let packet = tx.packet(1, &ifp, 134).unwrap();
        assert_eq!(&packet[..4], &[0, 1, 0x80, 0x80]);
        assert!(rx.receive(&packet[..133]).is_err());
        assert_eq!(rx.receive(&packet).unwrap(), [(1, ifp.as_slice())]);
        let next = tx.packet(2, b"d", 100).unwrap();
        assert_eq!(next, b"\x00\x02\x01d\x00\x00");
    }
}
