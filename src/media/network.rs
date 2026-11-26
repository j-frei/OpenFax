//! A paced bidirectional media endpoint for one negotiated fax transport.

use super::{
    rtp,
    spandsp::{AudioFax, Codec, Library, PacketFax},
    Mode, ResolutionFallbacks, T30Status, FRAME_SAMPLES,
};
use std::collections::HashMap;
use std::io;
use std::net::UdpSocket;
use std::path::Path;

pub(crate) struct Fax<'a> {
    engine: Engine<'a>,
    pub(crate) packets_sent: u64,
    pub(crate) packets_received: u64,
    dropped: u64,
}

enum Engine<'a> {
    Audio {
        modem: AudioFax<'a>,
        codec: Codec<'a>,
        tx: rtp::Sender,
        rx: JitterBuffer,
    },
    Packet(PacketFax<'a>),
}

impl<'a> Fax<'a> {
    #[cfg(test)]
    pub(crate) fn disable_receiver_ecm(&self) {
        match &self.engine {
            Engine::Audio { modem, .. } => modem.disable_receiver_ecm(),
            Engine::Packet(fax) => fax.disable_receiver_ecm(),
        }
    }

    #[cfg(test)]
    pub(crate) fn limit_receiver_resolution(&self, allow_fine: bool) {
        match &self.engine {
            Engine::Audio { modem, .. } => modem.limit_receiver_resolution(allow_fine),
            Engine::Packet(fax) => fax.limit_receiver_resolution(allow_fine),
        }
    }

    pub(crate) fn enable_resolution_fallbacks(
        &mut self,
        fallbacks: &ResolutionFallbacks,
    ) -> io::Result<()> {
        match &mut self.engine {
            Engine::Audio { modem, .. } => modem.enable_resolution_fallbacks(fallbacks),
            Engine::Packet(fax) => fax.enable_resolution_fallbacks(fallbacks),
        }
    }

    pub(crate) fn sender(
        library: &'a Library,
        mode: Mode,
        source: &Path,
        datagram_limit: usize,
    ) -> io::Result<Self> {
        Self::new(library, mode, source, datagram_limit, true)
    }

    #[cfg(test)]
    pub(crate) fn receiver(
        library: &'a Library,
        mode: Mode,
        output: &Path,
        datagram_limit: usize,
    ) -> io::Result<Self> {
        Self::new(library, mode, output, datagram_limit, false)
    }

    fn new(
        library: &'a Library,
        mode: Mode,
        path: &Path,
        datagram_limit: usize,
        sender: bool,
    ) -> io::Result<Self> {
        let engine = match mode {
            Mode::G711 | Mode::Auto => Engine::Audio {
                modem: if sender {
                    AudioFax::sender(library, path)?
                } else {
                    AudioFax::receiver(library, path)?
                },
                codec: Codec::alaw(library)?,
                tx: rtp::Sender::new()?,
                rx: JitterBuffer::default(),
            },
            Mode::T38 | Mode::T38Switch => {
                let mut fax = if sender {
                    PacketFax::sender(library, path)?
                } else {
                    PacketFax::receiver(library, path)?
                };
                fax.set_datagram_limit(datagram_limit);
                Engine::Packet(fax)
            }
        };
        Ok(Self {
            engine,
            packets_sent: 0,
            packets_received: 0,
            dropped: 0,
        })
    }

    pub(crate) fn set_datagram_limit(&mut self, limit: usize) {
        if let Engine::Packet(fax) = &mut self.engine {
            fax.set_datagram_limit(limit);
        }
    }

    pub(crate) fn disable_redundancy(&mut self) {
        if let Engine::Packet(fax) = &mut self.engine {
            fax.disable_redundancy();
        }
    }

    pub(crate) fn step(&mut self, socket: &UdpSocket) -> io::Result<()> {
        // Drain bounded input before advancing the modem by one 20 ms frame.
        let mut buffer = [0; 2048];
        let peer = socket.peer_addr()?;
        for _ in 0..64 {
            let size = match socket.recv_from(&mut buffer) {
                Ok((size, sender)) if sender == peer => size,
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let data = &buffer[..size];
            match &mut self.engine {
                Engine::Audio { rx, .. } => {
                    if let Some(frame) = rtp::audio_frame(data) {
                        rx.push(frame);
                    } else {
                        continue;
                    }
                }
                Engine::Packet(fax) => {
                    if let Err(error) = fax.receive(data) {
                        if error.kind() != io::ErrorKind::InvalidData {
                            return Err(error);
                        }
                        continue;
                    }
                }
            }
            self.packets_received += 1;
        }
        let mut transmit = |data: &[u8]| {
            match socket.send(data) {
                Ok(sent) if sent == data.len() => self.packets_sent += 1,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => self.dropped += 1,
                Err(error) => return Err(error),
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "short fax UDP write",
                    ))
                }
            }
            Ok(())
        };
        match &mut self.engine {
            Engine::Audio {
                modem,
                codec,
                tx,
                rx,
            } => {
                if let Some(samples) = rx.pop() {
                    modem.receive(&mut codec.decode(&samples)?)?;
                } else {
                    modem.missing_audio();
                }
                let mut samples = [0; FRAME_SAMPLES];
                modem.transmit(&mut samples)?;
                transmit(&tx.packet(&codec.encode(&samples)?))
            }
            Engine::Packet(fax) => fax.advance(FRAME_SAMPLES, |_, data| transmit(data)),
        }
    }

    pub(crate) fn add_counters_to(self, replacement: &mut Self) {
        replacement.packets_sent += self.packets_sent;
        replacement.packets_received += self.packets_received;
        replacement.dropped += self.dropped;
    }

    pub(crate) fn status(&self) -> T30Status {
        match &self.engine {
            Engine::Audio { modem, .. } => modem.status(),
            Engine::Packet(fax) => fax.status(),
        }
    }

    pub(crate) fn finish(&mut self) {
        match &mut self.engine {
            Engine::Audio { modem, .. } => modem.finish(),
            Engine::Packet(fax) => fax.finish(),
        }
    }
}

/// T.30 CNG tone and silence before a requested T.38 switch.
pub(crate) struct CallingTone<'a> {
    codec: Codec<'a>,
    tx: rtp::Sender,
    sample: usize,
}

impl<'a> CallingTone<'a> {
    pub(crate) fn new(library: &'a Library) -> io::Result<Self> {
        Ok(Self {
            codec: Codec::alaw(library)?,
            tx: rtp::Sender::new()?,
            sample: 0,
        })
    }

    pub(crate) fn step(&mut self, socket: &UdpSocket) -> io::Result<()> {
        const ON: usize = 4000; // 500 ms at 8000 Hz.
        const PERIOD: usize = 28000; // 500 ms on, 3000 ms off.
        let mut audio = [0; FRAME_SAMPLES];
        for value in &mut audio {
            if self.sample < ON {
                let phase = std::f32::consts::TAU * 1100.0 * self.sample as f32 / 8000.0;
                *value = (phase.sin() * 7500.0) as i16;
            }
            self.sample = (self.sample + 1) % PERIOD;
        }
        let packet = self.tx.packet(&self.codec.encode(&audio)?);
        match socket.send(&packet) {
            Ok(size) if size == packet.len() => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short CNG RTP write",
            )),
        }
    }
}

#[derive(Default)]
struct JitterBuffer {
    source: Option<(u32, u16)>,
    frames: HashMap<u16, [u8; FRAME_SAMPLES]>,
    startup_ticks: u8,
}

impl JitterBuffer {
    fn push(&mut self, (ssrc, sequence, samples): (u32, u16, &[u8; FRAME_SAMPLES])) {
        let (expected_ssrc, expected) = self.source.get_or_insert((ssrc, sequence));
        if *expected_ssrc != ssrc {
            return;
        }
        let ahead = sequence.wrapping_sub(*expected);
        if self.startup_ticks < 2 && (16..0x8000).contains(&ahead) {
            // A 183 response can queue early media before the call is answered.
            // Keep startup delay bounded when those packets arrive in a burst.
            *expected = sequence;
            self.frames.clear();
        }
        if sequence.wrapping_sub(*expected) < 16 {
            self.frames.entry(sequence).or_insert(*samples);
        }
    }

    fn pop(&mut self) -> Option<[u8; FRAME_SAMPLES]> {
        let (_, sequence) = self.source.as_mut()?;
        if self.startup_ticks < 2 {
            self.startup_ticks += 1;
            return None;
        }
        let frame = self.frames.remove(sequence);
        *sequence = sequence.wrapping_add(1);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_buffer_limits_early_media_backlog_and_discards_duplicates() {
        let mut buffer = JitterBuffer::default();
        let first = [0xd5; FRAME_SAMPLES];
        let recent = [0xaa; FRAME_SAMPLES];
        buffer.push((5, 65530, &first));
        buffer.push((5, 10, &recent));
        buffer.push((5, 10, &first));
        buffer.push((5, 9, &first));
        buffer.push((7, 10, &first));
        assert!(buffer.pop().is_none());
        assert!(buffer.pop().is_none());
        assert_eq!(buffer.pop(), Some(recent));
        assert!(buffer.pop().is_none());
    }
}
