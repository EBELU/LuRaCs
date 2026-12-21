//! Status, state-of-health, and 128-bit feature-mask decoders for ORTEC `digiDART` MCAs.

/// `MIOFEAT_*` bit indices for the 128-bit `SHOW_FEATURES` capability mask.
pub mod feature_bits {
    /// `MIOFEAT_CONVGAIN` (bit 0).
    pub const MIOFEAT_CONVGAIN: u8 = 0;
    /// `MIOFEAT_COARSEGAIN` (bit 1).
    pub const MIOFEAT_COARSEGAIN: u8 = 1;
    /// `MIOFEAT_FINEGAIN` (bit 2).
    pub const MIOFEAT_FINEGAIN: u8 = 2;
    /// `MIOFEAT_GAINSTAB` (bit 3).
    pub const MIOFEAT_GAINSTAB: u8 = 3;
    /// `MIOFEAT_ZEROSTAB` (bit 4).
    pub const MIOFEAT_ZEROSTAB: u8 = 4;
    /// `MIOFEAT_PHAMODE` (bit 5).
    pub const MIOFEAT_PHAMODE: u8 = 5;
    /// `MIOFEAT_SAMPMODE` (bit 8).
    pub const MIOFEAT_SAMPMODE: u8 = 8;
    /// `MIOFEAT_HVPOWER` (bit 11).
    pub const MIOFEAT_HVPOWER: u8 = 11;
    /// `MIOFEAT_HVENHANCED` (bit 12).
    pub const MIOFEAT_HVENHANCED: u8 = 12;
    /// `MIOFEAT_HVRANGE` (bit 13; cleared on `DigiDartLf`).
    pub const MIOFEAT_HVRANGE: u8 = 13;
    /// `MIOFEAT_AUTOPZ` (bit 14).
    pub const MIOFEAT_AUTOPZ: u8 = 14;
    /// `MIOFEAT_MANPZ` (bit 15).
    pub const MIOFEAT_MANPZ: u8 = 15;
    /// `MIOFEAT_CLOCK` (bit 16).
    pub const MIOFEAT_CLOCK: u8 = 16;
    /// `MIOFEAT_NOMADIC` (bit 19).
    pub const MIOFEAT_NOMADIC: u8 = 19;
    /// `MIOFEAT_APPDATA` (bit 20).
    pub const MIOFEAT_APPDATA: u8 = 20;
    /// `MIOFEAT_SERIALNUM` (bit 21).
    pub const MIOFEAT_SERIALNUM: u8 = 21;
    /// `MIOFEAT_AMPPOLARITY` (bit 24).
    pub const MIOFEAT_AMPPOLARITY: u8 = 24;
    /// `MIOFEAT_OPTIMIZE` (bit 25; cleared on `DigiDartLf`).
    pub const MIOFEAT_OPTIMIZE: u8 = 25;
    /// `MIOFEAT_STOPPZ` (bit 26).
    pub const MIOFEAT_STOPPZ: u8 = 26;
    /// `MIOFEAT_GATEMODE` (bit 31).
    pub const MIOFEAT_GATEMODE: u8 = 31;
    /// `MIOFEAT_DOWNLOAD` (bit 32; set on RS-232 serial only).
    pub const MIOFEAT_DOWNLOAD: u8 = 32;
    /// `MIOFEAT_LLD` (bit 34).
    pub const MIOFEAT_LLD: u8 = 34;
    /// `MIOFEAT_ULD` (bit 35).
    pub const MIOFEAT_ULD: u8 = 35;
    /// `MIOFEAT_STATPRESET` (bit 44).
    pub const MIOFEAT_STATPRESET: u8 = 44;
    /// `MIOFEAT_SHUTDOWN` (bit 46; cleared on `DigiDartLf`).
    pub const MIOFEAT_SHUTDOWN: u8 = 46;
    /// `MIOFEAT_ADVANCEDSHAPE` (bit 49).
    pub const MIOFEAT_ADVANCEDSHAPE: u8 = 49;
    /// `MIOFEAT_BLR` (bit 50).
    pub const MIOFEAT_BLR: u8 = 50;
    /// `MIOFEAT_SHOWSTAT` (bit 51).
    pub const MIOFEAT_SHOWSTAT: u8 = 51;
    /// `MIOFEAT_OVERPRESET` (bit 52).
    pub const MIOFEAT_OVERPRESET: u8 = 52;
    /// `MIOFEAT_FLOATFINE` (bit 55).
    pub const MIOFEAT_FLOATFINE: u8 = 55;
    /// `MIOFEAT_PUR` (bit 56; set on `DigiDartLf` only).
    pub const MIOFEAT_PUR: u8 = 56;
    /// `MIOFEAT_LISTGAINS` (bit 62).
    pub const MIOFEAT_LISTGAINS: u8 = 62;
    /// `MIOFEAT_MDAPRESET` (bit 68).
    pub const MIOFEAT_MDAPRESET: u8 = 68;
    /// `MIOFEAT_DSPPTRIG` (bit 72).
    pub const MIOFEAT_DSPPTRIG: u8 = 72;
    /// `MIOFEAT_COUNTRATE` (bit 74).
    pub const MIOFEAT_COUNTRATE: u8 = 74;
    /// `MIOFEAT_MULTIMDA` (bit 76).
    pub const MIOFEAT_MULTIMDA: u8 = 76;
    /// `MIOFEAT_NOCUSP` (bit 85).
    pub const MIOFEAT_NOCUSP: u8 = 85;
    /// `MIOFEAT_LISTGATE` (bit 87).
    pub const MIOFEAT_LISTGATE: u8 = 87;
    /// `MIOFEAT_MONITORS` (bit 88).
    pub const MIOFEAT_MONITORS: u8 = 88;
    /// `MIOFEAT_SMARTDET` (bit 89).
    pub const MIOFEAT_SMARTDET: u8 = 89;
    /// `MIOFEAT_NUCLIDEREPORT` (bit 90).
    pub const MIOFEAT_NUCLIDEREPORT: u8 = 90;
    /// `MIOFEAT_INTERACTDISPLAY` (bit 91).
    pub const MIOFEAT_INTERACTDISPLAY: u8 = 91;
    /// `MIOFEAT_ADVSTOREDSPECTRA` (bit 92).
    pub const MIOFEAT_ADVSTOREDSPECTRA: u8 = 92;
    /// `MIOFEAT_RS232` (bit 94; cleared in digiDART feature masks).
    pub const MIOFEAT_RS232: u8 = 94;
}

use std::time::Duration;

use crate::error::DigiDartError;
use crate::transport::{DigiDartModel, TransportKind};

/// `CONF_MASK` constant returned by `SHOW_CONFIGURATION_MASK`.
pub const CONF_MASK: [u32; 2] = [0x7FFF_FFFF, 0x8000_0000];

/// Milliseconds per digiDART live/true clock tick (50 ticks/s).
pub const TICK_DURATION_MS: u64 = 20;

/// Decoded `SHOW_STATUS` (`0x0093`) `$M` record containing four big-endian `u32` words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceStatus {
    /// Active device bitmask (`!= 0` while acquiring).
    pub active_mask: u32,
    /// Raw 16-bit hardware status bitfield (`digidart-mnl.pdf` p. 106).
    pub hw_status: u32,
    /// Elapsed live time in 20 ms ticks (50 ticks/s).
    pub live_ticks: u32,
    /// Elapsed true (real) time in 20 ms ticks (50 ticks/s).
    pub true_ticks: u32,
}

impl DeviceStatus {
    /// Bit 8: automatic pole-zero adjustment currently in progress.
    #[must_use]
    pub const fn auto_pz_in_progress(self) -> bool {
        (self.hw_status & (1 << 8)) != 0
    }

    /// Decodes a [`DeviceStatus`] from a 16-byte big-endian `SHOW_STATUS` payload.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Protocol`] if `payload.len() < 16`.
    pub fn from_payload(payload: &[u8]) -> Result<Self, DigiDartError> {
        let Some(first16) = payload.get(..16) else {
            return Err(DigiDartError::Protocol(format!(
                "SHOW_STATUS payload too short: expected at least 16 bytes, got {}",
                payload.len()
            )));
        };
        let (chunks, _) = first16.as_chunks::<4>();
        let &[c0, c1, c2, c3] = chunks else {
            return Err(DigiDartError::Protocol(
                "SHOW_STATUS payload alignment error".to_owned(),
            ));
        };
        let words = [
            u32::from_be_bytes(c0),
            u32::from_be_bytes(c1),
            u32::from_be_bytes(c2),
            u32::from_be_bytes(c3),
        ];
        Ok(Self::from_words(words))
    }

    /// Constructs a [`DeviceStatus`] from four decoded `u32` words `[live, true, active, hw_status]`.
    #[must_use]
    pub const fn from_words(words: [u32; 4]) -> Self {
        Self {
            active_mask: words[2],
            hw_status: words[3],
            live_ticks: words[0],
            true_ticks: words[1],
        }
    }

    /// Bit 2: high voltage enabled (`1` = enabled, `0` = disabled).
    #[must_use]
    pub const fn hv_enabled(self) -> bool {
        (self.hw_status & (1 << 2)) != 0
    }

    /// Bit 0: bias supply polarity (`false` = positive, `true` = negative).
    #[must_use]
    pub const fn hv_negative_polarity(self) -> bool {
        (self.hw_status & (1 << 0)) != 0
    }

    /// Bit 1 (active-low): bias supply overload (`true` when bit 1 is `0`).
    #[must_use]
    pub const fn hv_overload(self) -> bool {
        (self.hw_status & (1 << 1)) == 0
    }

    /// Returns `true` when acquisition is currently active (`active_mask != 0`).
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.active_mask != 0
    }

    /// Converts [`Self::live_ticks`] into a [`Duration`] at 20 ms/tick.
    #[must_use]
    pub const fn live_time(self) -> Duration {
        Duration::from_millis((self.live_ticks as u64) * TICK_DURATION_MS)
    }

    /// Bit 9: optimizer currently in progress.
    #[must_use]
    pub const fn optimize_in_progress(self) -> bool {
        (self.hw_status & (1 << 9)) != 0
    }

    /// Bit 5: optimizer run needed since initialization.
    #[must_use]
    pub const fn optimize_needed(self) -> bool {
        (self.hw_status & (1 << 5)) != 0
    }

    /// Bit 4: amplifier needs pole-zero adjustment since initialization.
    #[must_use]
    pub const fn pole_zero_needed(self) -> bool {
        (self.hw_status & (1 << 4)) != 0
    }

    /// Converts [`Self::true_ticks`] into a [`Duration`] at 20 ms/tick.
    #[must_use]
    pub const fn true_time(self) -> Duration {
        Duration::from_millis((self.true_ticks as u64) * TICK_DURATION_MS)
    }
}

/// Raw HV/SMART-1 state-of-health value reported by `SHOW_HV_HEALTH` (`0x00D2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StateOfHealth {
    /// Raw health code word returned by firmware (`0` indicates no fault).
    pub raw: u32,
}

impl StateOfHealth {
    /// Wraps a raw `SHOW_HV_HEALTH` value.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self { raw }
    }

    /// Returns `true` when `raw == 0`.
    #[must_use]
    pub const fn is_healthy(self) -> bool {
        self.raw == 0
    }
}

/// 128-bit `SHOW_FEATURES` capability mask (`[u32; 4]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FeatureMask(pub [u32; 4]);

impl FeatureMask {
    /// USB `DigiDart` (`PID 0x0005`) feature mask (41 bits set).
    pub const DIGIDART: Self = Self([0x8739_F93F, 0x409E_500C, 0x1FA0_1510, 0x0000_0000]);
    /// USB `DigiDartLf` (`PID 0x0021`) feature mask (39 bits set).
    pub const DIGIDART_LF: Self = Self([0x8539_D93F, 0x419E_100C, 0x1FA0_1510, 0x0000_0000]);
    /// RS-232 serial feature mask (42 bits set).
    pub const RS232: Self = Self([0x8739_F93F, 0x409E_500D, 0x1FA0_1510, 0x0000_0000]);

    /// Returns the total number of set capability bits.
    #[must_use]
    pub const fn count_ones(self) -> u32 {
        self.0[0]
            .count_ones()
            .saturating_add(self.0[1].count_ones())
            .saturating_add(self.0[2].count_ones())
            .saturating_add(self.0[3].count_ones())
    }

    /// Returns the 128-bit feature mask for the given transport and hardware model.
    #[must_use]
    pub const fn for_target(transport: TransportKind, model: DigiDartModel) -> Self {
        match (transport, model) {
            (TransportKind::Serial, _) => Self::RS232,
            (TransportKind::Usb, DigiDartModel::DigiDart) => Self::DIGIDART,
            (TransportKind::Usb, DigiDartModel::DigiDartLf) => Self::DIGIDART_LF,
        }
    }

    /// Wraps four 32-bit feature words.
    #[must_use]
    pub const fn from_words(words: [u32; 4]) -> Self {
        Self(words)
    }

    /// Returns `true` if `bit` (`0..=127`) is set in this feature mask.
    #[must_use]
    pub const fn is_feature(self, bit: u8) -> bool {
        let word_val = match bit / 32 {
            0 => self.0[0],
            1 => self.0[1],
            2 => self.0[2],
            3 => self.0[3],
            _ => return false,
        };
        let offset = bit % 32;
        (word_val & (1_u32 << offset)) != 0
    }

    /// Returns the underlying four 32-bit feature words.
    #[must_use]
    pub const fn words(self) -> [u32; 4] {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::feature_bits::*;
    use super::*;

    #[test]
    fn device_status_decodes_be_words_and_times() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&100_u32.to_be_bytes()); // 2.0 s live
        payload.extend_from_slice(&150_u32.to_be_bytes()); // 3.0 s true
        payload.extend_from_slice(&1_u32.to_be_bytes()); // active
        let hw: u32 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 8) | (1 << 9);
        payload.extend_from_slice(&hw.to_be_bytes());

        let status = DeviceStatus::from_payload(&payload).unwrap();
        assert_eq!(status.live_ticks, 100);
        assert_eq!(status.true_ticks, 150);
        assert_eq!(status.live_time(), Duration::from_secs(2));
        assert_eq!(status.true_time(), Duration::from_secs(3));
        assert!(status.is_active());
        assert!(matches!(
            DeviceStatus::from_payload(&[0; 15]),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn device_status_decodes_hw_bits() {
        // bits set: 0 (neg polarity), 2 (hv enabled), 4 (pz needed), 5 (opt needed),
        // 8 (auto pz active), 9 (opt active); bit 1 = 0 (overload!)
        let hw: u32 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 8) | (1 << 9);
        let status = DeviceStatus::from_words([0, 0, 1, hw]);
        assert!(status.hv_negative_polarity());
        assert!(status.hv_overload());
        assert!(status.hv_enabled());
        assert!(status.pole_zero_needed());
        assert!(status.optimize_needed());
        assert!(status.auto_pz_in_progress());
        assert!(status.optimize_in_progress());

        let normal = DeviceStatus::from_words([0, 0, 0, 1_u32 << 1_u32]);
        assert!(!normal.is_active());
        assert!(!normal.hv_negative_polarity());
        assert!(!normal.hv_overload());
        assert!(!normal.hv_enabled());
        assert!(!normal.pole_zero_needed());
        assert!(!normal.optimize_needed());
        assert!(!normal.auto_pz_in_progress());
        assert!(!normal.optimize_in_progress());
    }

    #[test]
    fn feature_mask_matches_all_three_target_variants() {
        let usb_dart = FeatureMask::for_target(TransportKind::Usb, DigiDartModel::DigiDart);
        assert_eq!(usb_dart.words(), [0x8739_F93F, 0x409E_500C, 0x1FA0_1510, 0]);
        assert_eq!(usb_dart.count_ones(), 41);

        let usb_lf = FeatureMask::for_target(TransportKind::Usb, DigiDartModel::DigiDartLf);
        assert_eq!(usb_lf.words(), [0x8539_D93F, 0x419E_100C, 0x1FA0_1510, 0]);
        assert_eq!(usb_lf.count_ones(), 39);

        let rs232 = FeatureMask::for_target(TransportKind::Serial, DigiDartModel::DigiDart);
        assert_eq!(rs232.words(), [0x8739_F93F, 0x409E_500D, 0x1FA0_1510, 0]);
        assert_eq!(rs232.count_ones(), 42);

        // DigiDartLf differences
        assert!(!usb_lf.is_feature(MIOFEAT_HVRANGE));
        assert!(!usb_lf.is_feature(MIOFEAT_OPTIMIZE));
        assert!(!usb_lf.is_feature(MIOFEAT_SHUTDOWN));
        assert!(usb_lf.is_feature(MIOFEAT_PUR));
        assert!(!usb_dart.is_feature(MIOFEAT_PUR));

        // RS-232 sets MIOFEAT_DOWNLOAD (32), NOT MIOFEAT_RS232 (94)
        assert!(rs232.is_feature(MIOFEAT_DOWNLOAD));
        assert!(!usb_dart.is_feature(MIOFEAT_DOWNLOAD));
        assert!(!rs232.is_feature(MIOFEAT_RS232));

        // Out-of-range bit returns false safely
        assert!(!usb_dart.is_feature(128));
        assert!(!usb_dart.is_feature(255));
    }

    #[test]
    fn feature_mask_expected_digidart_bits_are_set() {
        let usb_dart = FeatureMask::for_target(TransportKind::Usb, DigiDartModel::DigiDart);
        let expected_dart_bits = [
            MIOFEAT_CONVGAIN,
            MIOFEAT_COARSEGAIN,
            MIOFEAT_FINEGAIN,
            MIOFEAT_GAINSTAB,
            MIOFEAT_ZEROSTAB,
            MIOFEAT_PHAMODE,
            MIOFEAT_SAMPMODE,
            MIOFEAT_HVPOWER,
            MIOFEAT_HVENHANCED,
            MIOFEAT_HVRANGE,
            MIOFEAT_AUTOPZ,
            MIOFEAT_MANPZ,
            MIOFEAT_CLOCK,
            MIOFEAT_NOMADIC,
            MIOFEAT_APPDATA,
            MIOFEAT_SERIALNUM,
            MIOFEAT_AMPPOLARITY,
            MIOFEAT_OPTIMIZE,
            MIOFEAT_STOPPZ,
            MIOFEAT_GATEMODE,
            MIOFEAT_LLD,
            MIOFEAT_ULD,
            MIOFEAT_STATPRESET,
            MIOFEAT_SHUTDOWN,
            MIOFEAT_ADVANCEDSHAPE,
            MIOFEAT_BLR,
            MIOFEAT_SHOWSTAT,
            MIOFEAT_OVERPRESET,
            MIOFEAT_FLOATFINE,
            MIOFEAT_LISTGAINS,
            MIOFEAT_MDAPRESET,
            MIOFEAT_DSPPTRIG,
            MIOFEAT_COUNTRATE,
            MIOFEAT_MULTIMDA,
            MIOFEAT_NOCUSP,
            MIOFEAT_LISTGATE,
            MIOFEAT_MONITORS,
            MIOFEAT_SMARTDET,
            MIOFEAT_NUCLIDEREPORT,
            MIOFEAT_INTERACTDISPLAY,
            MIOFEAT_ADVSTOREDSPECTRA,
        ];
        for bit in expected_dart_bits {
            assert!(
                usb_dart.is_feature(bit),
                "expected bit {bit} set on DigiDart"
            );
        }
    }

    #[test]
    fn state_of_health_and_conf_mask() {
        assert!(StateOfHealth::from_raw(0).is_healthy());
        assert!(!StateOfHealth::from_raw(1).is_healthy());
        assert_eq!(CONF_MASK, [0x7FFF_FFFF, 0x8000_0000]);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn status_types_serde_round_trip() {
        let status = DeviceStatus::from_words([10, 20, 1, 6]);
        assert_eq!(
            serde_json::from_str::<DeviceStatus>(&serde_json::to_string(&status).unwrap()).unwrap(),
            status
        );
        let soh = StateOfHealth::from_raw(3);
        assert_eq!(
            serde_json::from_str::<StateOfHealth>(&serde_json::to_string(&soh).unwrap()).unwrap(),
            soh
        );
        let fm = FeatureMask::DIGIDART;
        assert_eq!(
            serde_json::from_str::<FeatureMask>(&serde_json::to_string(&fm).unwrap()).unwrap(),
            fm
        );
    }
}
