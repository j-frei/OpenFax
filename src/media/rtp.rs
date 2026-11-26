//! RTP v2 framing and the static G.711 PCMA payload assignment.

use std::io;

const PCMA: u8 = 8;
const HEADER: usize = 12;

pub(super) struct Sender {
    sequence: u16,
    timestamp: u32,
    ssrc: u32,
    first: bool,
}

impl Sender {
    pub(super) fn new() -> io::Result<Self> {
        let mut random = [0; 10];
        getrandom::fill(&mut random)
            .map_err(|_| io::Error::other("OS random generator unavailable"))?;
        Ok(Self {
            sequence: u16::from_be_bytes(random[..2].try_into().unwrap()),
            timestamp: u32::from_be_bytes(random[2..6].try_into().unwrap()),
            ssrc: u32::from_be_bytes(random[6..].try_into().unwrap()),
            first: true,
        })
    }

    pub(super) fn packet(
        &mut self,
        samples: &[u8; super::FRAME_SAMPLES],
    ) -> [u8; HEADER + super::FRAME_SAMPLES] {
        let mut packet = [0; HEADER + super::FRAME_SAMPLES];
        packet[0] = 0x80;
        packet[1] = PCMA | if self.first { 0x80 } else { 0 };
        packet[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        packet[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        packet[8..12].copy_from_slice(&self.ssrc.to_be_bytes());
        packet[HEADER..].copy_from_slice(samples);
        self.first = false;
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(samples.len() as u32);
        packet
    }
}

pub(super) fn audio_frame(packet: &[u8]) -> Option<(u32, u16, &[u8; super::FRAME_SAMPLES])> {
    let samples = pcma_payload(packet)?;
    let sequence = u16::from_be_bytes(packet[2..4].try_into().unwrap());
    let ssrc = u32::from_be_bytes(packet[8..12].try_into().unwrap());
    Some((ssrc, sequence, samples))
}

pub(super) fn pcma_payload(packet: &[u8]) -> Option<&[u8; super::FRAME_SAMPLES]> {
    if packet.len() < HEADER || packet[0] >> 6 != 2 || packet[1] & 0x7f != PCMA {
        return None;
    }
    let padding = if packet[0] & 0x20 != 0 {
        let len = usize::from(*packet.last()?);
        if len == 0 {
            return None;
        }
        len
    } else {
        0
    };
    let mut start = HEADER + usize::from(packet[0] & 15) * 4;
    let end = packet.len().checked_sub(padding)?;
    if packet[0] & 0x10 != 0 {
        let ext = packet.get(start..start + 4)?;
        start += 4 + usize::from(u16::from_be_bytes([ext[2], ext[3]])) * 4;
    }
    packet.get(start..end)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_network_byte_order_and_wraps_sequence_and_timestamp() {
        let mut sender = Sender {
            sequence: u16::MAX,
            timestamp: u32::MAX - 159,
            ssrc: 0x12345678,
            first: true,
        };
        let frame = [0xd5; super::super::FRAME_SAMPLES];
        let first = sender.packet(&frame);
        assert_eq!(
            &first[..HEADER],
            &[0x80, 0x88, 255, 255, 255, 255, 255, 96, 0x12, 0x34, 0x56, 0x78]
        );
        assert_eq!(pcma_payload(&first), Some(&frame));
        let next = sender.packet(&frame);
        assert_eq!(&next[..8], &[0x80, 8, 0, 0, 0, 0, 0, 0]);
        assert!(pcma_payload(&next[..HEADER + 5]).is_none());
    }

    #[test]
    fn skips_csrc_extensions_and_padding() {
        let mut packet = vec![0xb1, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        packet.extend([1, 2, 3, 4]); // One CSRC.
        packet.extend([0xbe, 0xde, 0, 1, 0, 0, 0, 0]); // A one-word header extension.
        packet.extend([0xd5; super::super::FRAME_SAMPLES]);
        packet.extend([0, 2]);
        assert_eq!(
            pcma_payload(&packet),
            Some(&[0xd5; super::super::FRAME_SAMPLES])
        );
    }
}
