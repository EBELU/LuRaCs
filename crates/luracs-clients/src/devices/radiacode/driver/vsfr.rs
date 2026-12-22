//! `VSFR` register definitions, subword normalization, and register read/write operations for [`RadiacodeDriver`].

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use super::numeric::encode_scaled_u32;
use super::{DEFAULT_TIMEOUT, RadiacodeDriver};
use crate::devices::radiacode::protocol::{self, Vsfr};
use crate::driver::DeviceError;

/// Ordered list of readable user-facing `VSFR` registers probed in a single
/// `RD_VIRT_SFR_BATCH` (`0x082A`) transaction.
///
/// Bit `i` in `vsfr_valid_mask` corresponds to `PROBED_VSFRS[i]`.
/// Internal factory/transient registers (`SOUND_VOL` `0x0521` piezo drive trim,
/// `DISP_BACKLT_ON` `0x0516` instantaneous lamp state) are intentionally excluded.
pub(super) const PROBED_VSFRS: [u32; 19] = [
    Vsfr::TempDegC as u32,    // 0
    Vsfr::SoundOn as u32,     // 1
    Vsfr::SoundCtrl as u32,   // 2
    Vsfr::VibroOn as u32,     // 3
    Vsfr::VibroCtrl as u32,   // 4
    Vsfr::LedsOn as u32,      // 5
    Vsfr::DispBrt as u32,     // 6
    Vsfr::DispOffTime as u32, // 7
    Vsfr::DispDir as u32,     // 8
    Vsfr::DeviceLang as u32,  // 9
    Vsfr::DsUnits as u32,     // 10
    Vsfr::CrUnits as u32,     // 11
    Vsfr::UseNsvH as u32,     // 12
    Vsfr::DrLev1UrH as u32,   // 13
    Vsfr::DrLev2UrH as u32,   // 14
    Vsfr::DsLev1Ur as u32,    // 15
    Vsfr::DsLev2Ur as u32,    // 16
    Vsfr::CrLev1Cp10s as u32, // 17
    Vsfr::CrLev2Cp10s as u32, // 18
];

pub(super) const IDX_TEMP_DEGC: usize = 0;
pub(super) const IDX_SOUND_ON: usize = 1;
pub(super) const IDX_SOUND_CTRL: usize = 2;
pub(super) const IDX_VIBRO_ON: usize = 3;
pub(super) const IDX_VIBRO_CTRL: usize = 4;
pub(super) const IDX_LEDS_ON: usize = 5;
pub(super) const IDX_DISP_BRT: usize = 6;
pub(super) const IDX_DISP_OFF_TIME: usize = 7;
pub(super) const IDX_DISP_DIR: usize = 8;
pub(super) const IDX_DEVICE_LANG: usize = 9;
pub(super) const IDX_DS_UNITS: usize = 10;
pub(super) const IDX_CR_UNITS: usize = 11;
pub(super) const IDX_USE_NSV_H: usize = 12;
pub(super) const IDX_DR_LEV1: usize = 13;
pub(super) const IDX_DR_LEV2: usize = 14;
pub(super) const IDX_DS_LEV1: usize = 15;
pub(super) const IDX_DS_LEV2: usize = 16;
pub(super) const IDX_CR_LEV1: usize = 17;
pub(super) const IDX_CR_LEV2: usize = 18;

impl RadiacodeDriver {
    pub(super) async fn apply_vsfr_choice_setting(
        &self,
        id: &str,
        choice: &str,
    ) -> Result<(), DeviceError> {
        match id {
            "display_off_time" => {
                let raw = Self::encode_disp_off_time(choice)?;
                self.write_vsfr_u32(Vsfr::DispOffTime, raw, Some(IDX_DISP_OFF_TIME))
                    .await
            }
            "display_direction" => {
                let raw = Self::encode_disp_dir(choice)?;
                self.write_vsfr_u32(Vsfr::DispDir, raw, Some(IDX_DISP_DIR))
                    .await
            }
            "device_language" => {
                let raw = Self::encode_device_lang(choice)?;
                self.write_device_language(raw).await
            }
            "dose_units" => {
                let sv_flag = match choice {
                    "Sv" => 1_u32,
                    "R" => 0_u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode dose_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::DsUnits, sv_flag, Some(IDX_DS_UNITS))
                    .await
            }
            "count_rate_units" => {
                let cpm_flag = match choice {
                    "CPS" => 0_u32,
                    "CPM" => 1_u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode count_rate_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::CrUnits, cpm_flag, Some(IDX_CR_UNITS))
                    .await
            }
            _ => Err(DeviceError::NotSupported("unknown choice setting")),
        }
    }

    pub(super) async fn apply_vsfr_float_setting(
        &self,
        id: &str,
        val: f64,
    ) -> Result<(), DeviceError> {
        let (vsfr, idx, scale) = match id {
            "alarm_dr_l1_usv_h" => (Vsfr::DrLev1UrH, IDX_DR_LEV1, 100.0_f64),
            "alarm_dr_l2_usv_h" => (Vsfr::DrLev2UrH, IDX_DR_LEV2, 100.0_f64),
            "alarm_dose_l1_usv" => (Vsfr::DsLev1Ur, IDX_DS_LEV1, 100.0_f64),
            "alarm_dose_l2_usv" => (Vsfr::DsLev2Ur, IDX_DS_LEV2, 100.0_f64),
            "alarm_cr_l1_cps" => (Vsfr::CrLev1Cp10s, IDX_CR_LEV1, 10.0_f64),
            "alarm_cr_l2_cps" => (Vsfr::CrLev2Cp10s, IDX_CR_LEV2, 10.0_f64),
            _ => return Err(DeviceError::NotSupported("unknown float setting")),
        };
        let raw = encode_scaled_u32(val, scale, id)?;
        self.write_vsfr_u32(vsfr, raw, Some(idx)).await
    }

    pub(super) const fn decode_device_lang(raw: u32) -> &'static str {
        if Self::extract_subword(raw, 8, 1) == 0 {
            "Russian"
        } else {
            "English"
        }
    }

    pub(super) const fn decode_disp_dir(raw: u32) -> &'static str {
        match Self::extract_subword(raw, 8, 2) {
            1 => "Right",
            2 => "Left",
            _ => "Auto",
        }
    }

    pub(super) const fn decode_disp_off_time(raw: u32) -> &'static str {
        match raw {
            0 => "5 s",
            1 => "10 s",
            2 => "15 s",
            _ => "30 s",
        }
    }

    fn encode_device_lang(label: &str) -> Result<u32, DeviceError> {
        match label {
            "Russian" => Ok(0),
            "English" => Ok(1),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode device language {other:?}"
            ))),
        }
    }

    fn encode_disp_dir(label: &str) -> Result<u32, DeviceError> {
        match label {
            "Auto" => Ok(0),
            "Right" => Ok(1),
            "Left" => Ok(2),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode display orientation {other:?}"
            ))),
        }
    }

    fn encode_disp_off_time(label: &str) -> Result<u32, DeviceError> {
        match label {
            "5 s" => Ok(0),
            "10 s" => Ok(1),
            "15 s" => Ok(2),
            "30 s" => Ok(3),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode display auto-off timeout {other:?}"
            ))),
        }
    }

    /// Extracts an 8-bit or 16-bit subword from a 32-bit `RD_VIRT_SFR_BATCH` register word.
    ///
    /// Depending on firmware revision, sub-32-bit `VSFR` values are packed in either the low bits
    /// (`0x0000_00XX` / `0x0000_XXXX`) or the high bits (`0xXX00_0000` / `0xXXXX_0000`).
    /// Only falls back to the high bits when all lower bits are zero AND the high value is within
    /// `max_valid`, preventing uninitialized upper-byte firmware garbage from turning `0` (OFF)
    /// into a non-zero (ON) value on readback.
    const fn extract_subword(raw: u32, bits: u32, max_valid: u32) -> u32 {
        let low_mask = (1_u32 << bits).wrapping_sub(1);
        let low = raw & low_mask;
        let shift = 32_u32.saturating_sub(bits);
        let lower_mask = (1_u32 << shift).wrapping_sub(1);
        let high = raw >> shift;
        if (raw & lower_mask) == 0 && high != 0 && high <= max_valid {
            high
        } else {
            low
        }
    }

    const fn extract_vibro_ctrl(raw: u32) -> u32 {
        let low16 = raw & 0xFFFF;
        if low16 != 0 {
            low16
        } else if raw.trailing_zeros() >= 24 && (raw >> 24) != 0 {
            raw >> 24
        } else if raw.trailing_zeros() >= 16 && ((raw >> 16) & !0xFF) == 0 {
            (raw >> 16) & 0xFF
        } else {
            0
        }
    }

    const fn normalize_probed_vsfr(idx: usize, raw: u32) -> u32 {
        match idx {
            IDX_SOUND_CTRL => Self::extract_subword(raw, 16, 0xFF),
            IDX_VIBRO_CTRL => Self::extract_vibro_ctrl(raw),
            IDX_SOUND_ON | IDX_VIBRO_ON | IDX_LEDS_ON | IDX_DEVICE_LANG | IDX_DS_UNITS
            | IDX_CR_UNITS | IDX_USE_NSV_H => Self::extract_subword(raw, 8, 1),
            IDX_DISP_DIR => Self::extract_subword(raw, 8, 2),
            IDX_DISP_OFF_TIME => Self::extract_subword(raw, 8, 3),
            IDX_DISP_BRT => Self::extract_subword(raw, 8, 9),
            _ => raw,
        }
    }

    async fn read_single_u8_vsfr_locked(
        &self,
        rx_buf: &mut Vec<u8>,
        vsfr: Vsfr,
    ) -> Result<Option<u32>, DeviceError> {
        let seq = self.next_seq();
        let vals = protocol::read_vsfr_batch_buffered(
            &*self.link,
            rx_buf,
            seq,
            &[vsfr as u32],
            DEFAULT_TIMEOUT,
        )
        .await?;
        Ok(vals
            .first()
            .copied()
            .flatten()
            .map(|raw| Self::extract_subword(raw, 8, 1)))
    }

    pub(super) async fn refresh_probed_vsfrs_locked(
        &self,
        rx_buf: &mut Vec<u8>,
    ) -> Result<bool, DeviceError> {
        let known_mask = self.vsfr_valid_mask.load(Ordering::Relaxed);
        let (indices, ids, replace_mask): (Vec<usize>, Vec<u32>, bool) = if known_mask == 0 {
            (
                (0..PROBED_VSFRS.len()).collect(),
                PROBED_VSFRS.to_vec(),
                true,
            )
        } else {
            let mut idxs = Vec::with_capacity(PROBED_VSFRS.len());
            let mut req_ids = Vec::with_capacity(PROBED_VSFRS.len());
            for (idx, &id) in PROBED_VSFRS.iter().enumerate() {
                if ((known_mask >> idx) & 1) != 0 {
                    idxs.push(idx);
                    req_ids.push(id);
                }
            }
            (idxs, req_ids, false)
        };

        let seq = self.next_seq();
        match protocol::read_vsfr_batch_buffered(&*self.link, rx_buf, seq, &ids, DEFAULT_TIMEOUT)
            .await
        {
            Ok(vals) => {
                self.store_probed_vsfrs(&indices, &vals, replace_mask);
                Ok(true)
            }
            Err(DeviceError::Link(err)) => Err(DeviceError::Link(err)),
            Err(err) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %err,
                    "RadiaCode VSFR batch read unavailable"
                );
                Ok(false)
            }
        }
    }

    fn set_cached_vsfr(&self, idx: usize, val: u32) {
        if let Some(slot) = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(idx)
        {
            *slot = Some(val);
        }
    }

    fn store_probed_vsfrs(&self, indices: &[usize], vals: &[Option<u32>], replace_mask: bool) {
        let mut mask = if replace_mask {
            0_u32
        } else {
            self.vsfr_valid_mask.load(Ordering::Relaxed)
        };
        let mut temp_bits: Option<u32> = None;
        let mut cache = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if replace_mask {
            *cache = [None; PROBED_VSFRS.len()];
        }
        for (&idx, &opt) in indices.iter().zip(vals.iter()) {
            let Some(slot) = cache.get_mut(idx) else {
                continue;
            };
            let normalized = opt.map(|raw| Self::normalize_probed_vsfr(idx, raw));
            if let Some(norm) = normalized {
                *slot = Some(norm);
                mask |= 1_u32 << idx;
                if idx == IDX_TEMP_DEGC {
                    temp_bits = Some(norm);
                }
            } else if replace_mask {
                *slot = None;
            }
        }
        drop(cache);
        self.vsfr_valid_mask.store(mask, Ordering::Relaxed);

        if let Some(raw_bits) = temp_bits {
            let temp_c = f64::from(f32::from_bits(raw_bits));
            if temp_c.is_finite() && (-60.0_f64..=120.0_f64).contains(&temp_c) {
                self.latest_status
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .temperature = temp_c;
            }
        }
    }

    pub(super) async fn update_ctrl_bits(
        &self,
        vsfr: Vsfr,
        cache_idx: usize,
        bits: u32,
        enable: bool,
        forbid_mask: u32,
    ) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let cached = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(cache_idx)
            .copied()
            .flatten();
        let current = if let Some(val) = cached {
            val
        } else {
            let seq = self.next_seq();
            let vals = protocol::read_vsfr_batch_buffered(
                &*self.link,
                &mut rx_buf,
                seq,
                &[vsfr as u32],
                DEFAULT_TIMEOUT,
            )
            .await?;
            vals.first()
                .copied()
                .flatten()
                .map_or(0, |raw| Self::normalize_probed_vsfr(cache_idx, raw))
        };
        let next = (if enable {
            current | bits
        } else {
            current & !bits
        }) & !forbid_mask;
        let seq = self.next_seq();
        protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            vsfr as u32,
            next,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(rx_buf);
        self.set_cached_vsfr(cache_idx, next);
        Ok(())
    }

    async fn write_device_language(&self, target: u32) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;

        // 1. Primary path: standard 4-byte WR_VIRT_SFR (0x0825)
        let seq_primary = self.next_seq();
        let primary_res = protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq_primary,
            Vsfr::DeviceLang as u32,
            target,
            DEFAULT_TIMEOUT,
        )
        .await;
        if let Err(DeviceError::Link(err)) = primary_res {
            return Err(DeviceError::Link(err));
        }

        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
        {
            if (actual != 0) == (target != 0) {
                drop(rx_buf);
                self.set_cached_vsfr(IDX_DEVICE_LANG, target);
                return Ok(());
            }
        } else if primary_res.is_ok() {
            drop(rx_buf);
            self.set_cached_vsfr(IDX_DEVICE_LANG, target);
            return Ok(());
        }

        // 2. Fallback A: WR_VIRT_SFR_BATCH (0x082B), used by modern BLE/Web configurators
        let seq_batch = self.next_seq();
        if let Err(DeviceError::Link(err)) = protocol::write_vsfr_batch_buffered(
            &*self.link,
            &mut rx_buf,
            seq_batch,
            &[(Vsfr::DeviceLang as u32, target)],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            return Err(DeviceError::Link(err));
        }
        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
            && (actual != 0) == (target != 0)
        {
            drop(rx_buf);
            self.set_cached_vsfr(IDX_DEVICE_LANG, target);
            return Ok(());
        }

        // 3. Fallback B: 1-byte u8 WR_VIRT_SFR (0x0825) for firmwares expecting exact Size=1 width
        let seq_raw = self.next_seq();
        let target_byte = u8::try_from(target).unwrap_or(0);
        if let Err(DeviceError::Link(err)) = protocol::write_vsfr_raw_buffered(
            &*self.link,
            &mut rx_buf,
            seq_raw,
            Vsfr::DeviceLang as u32,
            &[target_byte],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            return Err(DeviceError::Link(err));
        }
        let final_read = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await?;
        drop(rx_buf);

        if let Some(actual) = final_read {
            self.set_cached_vsfr(IDX_DEVICE_LANG, actual);
            if (actual != 0) == (target != 0) {
                return Ok(());
            }
        }

        Err(DeviceError::Hardware(
            "detector firmware ignored language change (language is locked on this firmware)"
                .into(),
        ))
    }

    pub(super) async fn write_vsfr_u32(
        &self,
        vsfr: Vsfr,
        val: u32,
        cache_idx: Option<usize>,
    ) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let seq = self.next_seq();
        protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            vsfr as u32,
            val,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(rx_buf);
        if let Some(idx) = cache_idx {
            self.set_cached_vsfr(idx, val);
        }
        Ok(())
    }
}

#[cfg(test)]
mod subword_tests {
    use super::*;

    #[test]
    fn normalize_probed_vsfr_rejects_upper_garbage_when_zero_and_accepts_clean_high_byte() {
        // Low-byte packed OFF (0) with uninitialized upper garbage must decode as 0 (OFF).
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x4200_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0102_0300),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_ON, 0x00FF_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0xAB12_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_CTRL, 0x0102_0000),
            0
        );

        // Clean high-byte packed firmwares (`0x0100_0000` for bool ON, `0x0200_0000` for DispDir/OffTime).
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0100_0000),
            1
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_DIR, 0x0200_0000),
            2
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_OFF_TIME, 0x0300_0000),
            3
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_BRT, 0x0700_0000),
            7
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0x00FD_0000),
            0xFD
        );

        // Standard low-byte packed values.
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0001),
            1
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0000),
            0
        );
    }
}
