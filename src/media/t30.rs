//! Raster capabilities in ITU-T T.30 Table 2 and phase B confirmation.

use crate::document::Resolution;
use serde::Serialize;
use std::cell::Cell;

pub(super) const DIS: u8 = 0x80;
const DCS: u8 = 0x82;
const CFR: u8 = 0x84;
const FTT: u8 = 0x44;
const PPR: u8 = 0xbc; // T.30 Annex A.4.4, partial page request.
const FINE: usize = 15;
const ECM: usize = 27;
const T6: usize = 31;
const SUPERFINE: usize = 41;
const DPI_300: usize = 42;
const DPI_400_OR_R16: usize = 43;
const INCH: usize = 44;
const METRIC: usize = 45;
const DPI_600: usize = 105;
const DPI_1200: usize = 106;
const DPI_300_600: usize = 107;
const DPI_400_800: usize = 108;
const DPI_600_1200: usize = 109;
const T43: usize = 36;
const JPEG: usize = 68;
const FULL_COLOUR: usize = 69;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct ReceiverCapabilities {
    pub fine: bool,
    pub superfine: bool,
    pub dpi_300: bool,
    pub dpi_400_or_r16: bool,
    pub prefers_inch: bool,
    pub prefers_metric: bool,
    pub dpi_600: bool,
    pub dpi_1200: bool,
    pub dpi_300_600: bool,
    pub dpi_400_800: bool,
    pub dpi_600_1200: bool,
    pub ecm: bool,
    pub t6: bool,
    pub jpeg: bool,
    pub full_colour: bool,
    pub t43: bool,
}

impl ReceiverCapabilities {
    pub(crate) fn supports(self, resolution: Resolution) -> bool {
        match resolution {
            Resolution::Standard => true,
            Resolution::Fine => self.fine,
            Resolution::Superfine => self.superfine,
            Resolution::Dpi300 => self.dpi_300,
            Resolution::R16 => self.dpi_400_or_r16 && (self.prefers_metric || self.prefers_inch),
            Resolution::Dpi600 => self.ecm && self.dpi_600,
            Resolution::Dpi1200 => self.ecm && self.dpi_1200,
            Resolution::Dpi300x600 => self.ecm && self.dpi_300_600,
            Resolution::Dpi400x800 => self.ecm && self.dpi_400_800 && self.dpi_400_or_r16,
            Resolution::Dpi600x1200 => self.ecm && self.dpi_600_1200,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RasterMode {
    Standard,
    Fine,
    Superfine,
    Dpi300,
    R16,
    Dpi400,
    Dpi600,
    Dpi1200,
    Dpi300x600,
    Dpi400x800,
    Dpi600x1200,
    OtherOrMixed,
}

impl RasterMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard monochrome",
            Self::Fine => "Fine monochrome",
            Self::Superfine => "R8 superfine monochrome",
            Self::Dpi300 => "300 x 300 dpi monochrome",
            Self::R16 => "R16 monochrome",
            Self::Dpi400 => "400 x 400 dpi monochrome",
            Self::Dpi600 => "600 x 600 dpi monochrome",
            Self::Dpi1200 => "1200 x 1200 dpi monochrome",
            Self::Dpi300x600 => "300 x 600 dpi monochrome",
            Self::Dpi400x800 => "400 x 800 dpi monochrome",
            Self::Dpi600x1200 => "600 x 1200 dpi monochrome",
            Self::OtherOrMixed => "Other or mixed raster modes",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct RasterNegotiation {
    pub receiver_dis: Option<ReceiverCapabilities>,
    pub last_dcs: Option<RasterMode>,
    pub accepted_by_cfr: Option<RasterMode>,
    pub standard_fallback_selected: bool,
    /// ECM selection on the last DCS which was answered by CFR.
    pub accepted_ecm: Option<bool>,
    pub accepted_t6: Option<bool>,
    pub unsupported_resolution: bool,
    pub ecm_partial_page_requests: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_resolution: Option<Resolution>,
}

impl RasterNegotiation {
    pub fn selected_fallback(self) -> Option<Resolution> {
        self.fallback_resolution.or(self
            .standard_fallback_selected
            .then_some(Resolution::Standard))
    }
}

#[derive(Default)]
pub(super) struct Monitor {
    pub(super) evidence: Cell<RasterNegotiation>,
    awaiting_confirmation: Cell<Option<(RasterMode, bool, bool)>>,
}

impl Monitor {
    pub(super) fn observe(&self, incoming: bool, frame: &[u8]) {
        let [0xff, 0x13, fcf, fields @ ..] = frame else {
            return;
        };
        let mut evidence = self.evidence.get();
        match (incoming, *fcf & 0xfe) {
            (true, DIS) if *fcf == DIS && fields.len() >= 3 => {
                let jpeg = bit(fields, JPEG);
                evidence.receiver_dis = Some(ReceiverCapabilities {
                    fine: bit(fields, FINE),
                    superfine: bit(fields, SUPERFINE),
                    dpi_300: bit(fields, DPI_300),
                    dpi_400_or_r16: bit(fields, DPI_400_OR_R16),
                    prefers_inch: bit(fields, INCH),
                    prefers_metric: bit(fields, METRIC),
                    dpi_600: bit(fields, DPI_600),
                    dpi_1200: bit(fields, DPI_1200),
                    dpi_300_600: bit(fields, DPI_300_600),
                    dpi_400_800: bit(fields, DPI_400_800),
                    dpi_600_1200: bit(fields, DPI_600_1200),
                    ecm: bit(fields, ECM),
                    t6: bit(fields, T6),
                    jpeg,
                    full_colour: jpeg && bit(fields, FULL_COLOUR),
                    t43: jpeg && bit(fields, T43),
                });
                self.awaiting_confirmation.set(None);
            }
            (false, DCS) if fields.len() >= 3 => {
                let mut modes = [
                    (DPI_1200, RasterMode::Dpi1200),
                    (DPI_600_1200, RasterMode::Dpi600x1200),
                    (DPI_600, RasterMode::Dpi600),
                    (DPI_400_800, RasterMode::Dpi400x800),
                    (DPI_300_600, RasterMode::Dpi300x600),
                    (
                        DPI_400_OR_R16,
                        if bit(fields, INCH) {
                            RasterMode::Dpi400
                        } else {
                            RasterMode::R16
                        },
                    ),
                    (DPI_300, RasterMode::Dpi300),
                    (SUPERFINE, RasterMode::Superfine),
                    (FINE, RasterMode::Fine),
                ]
                .into_iter()
                .filter_map(|(number, mode)| bit(fields, number).then_some(mode));
                let mode = modes.next().unwrap_or(RasterMode::Standard);
                let mode = if modes.next().is_some()
                    || [T43, JPEG, 92, 93, 94, 98]
                        .into_iter()
                        .any(|number| bit(fields, number))
                {
                    RasterMode::OtherOrMixed
                } else {
                    mode
                };
                evidence.last_dcs = Some(mode);
                self.awaiting_confirmation
                    .set(Some((mode, bit(fields, ECM), bit(fields, T6))));
            }
            (true, CFR) if fields.is_empty() => {
                if let Some((mode, ecm, t6)) = self.awaiting_confirmation.take() {
                    evidence.accepted_ecm = Some(ecm);
                    evidence.accepted_t6 = Some(t6);
                    evidence.accepted_by_cfr = Some(match evidence.accepted_by_cfr {
                        Some(previous) if previous != mode => RasterMode::OtherOrMixed,
                        _ => mode,
                    });
                }
            }
            (true, PPR) if fields.len() == 32 => {
                evidence.ecm_partial_page_requests =
                    evidence.ecm_partial_page_requests.saturating_add(1);
            }
            (true, FTT) if fields.is_empty() => self.awaiting_confirmation.set(None),
            _ => {}
        }
        self.evidence.set(evidence);
    }
}

fn bit(fields: &[u8], number: usize) -> bool {
    let index = number - 1;
    fields
        .get(index / 8)
        .is_some_and(|value| value & (1 << (index % 8)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_advertisement_command_and_acceptance_independently() {
        let monitor = Monitor::default();
        monitor.observe(true, &[0xff, 0x13, DIS, 0, 0x40, 0]);
        monitor.observe(false, &[0xff, 0x13, DCS | 1, 0, 0x40, 0]);
        let evidence = monitor.evidence.get();
        assert!(evidence.receiver_dis.unwrap().fine);
        assert_eq!(evidence.last_dcs, Some(RasterMode::Fine));
        assert_eq!(evidence.accepted_by_cfr, None);
        monitor.observe(true, &[0xff, 0x13, CFR | 1]);
        assert_eq!(
            monitor.evidence.get().accepted_by_cfr,
            Some(RasterMode::Fine)
        );
        monitor.observe(false, &[0xff, 0x13, DCS, 0, 0, 0]);
        monitor.observe(true, &[0xff, 0x13, FTT | 1]);
        monitor.observe(true, &[0xff, 0x13, CFR]);
        assert_eq!(
            monitor.evidence.get().accepted_by_cfr,
            Some(RasterMode::Fine)
        );
        monitor.observe(false, &[0xff, 0x13, DCS, 0, 0, 0]);
        monitor.observe(true, &[0xff, 0x13, CFR]);
        assert_eq!(
            monitor.evidence.get().accepted_by_cfr,
            Some(RasterMode::OtherOrMixed)
        );
    }
}
