//! Full-Speed USB binary command dispatch handlers for [`MockUsbTransport`].

use super::PHA_VIEW_CHANNELS;
use super::usb::MockUsbTransport;
use super::wire::{
    i32_to_u32_bits, parse_cstr, parse_two_cstrs, put_i32_be, read_f32_be, read_u32_be, reply_err,
    reply_f32, reply_f32x3, reply_ok, reply_raw_struct, reply_string, reply_u32, reply_u32x2,
    reply_u32x3, reply_u32x4, u32_to_i32_bits, u64_to_f32_lossy,
};
use crate::error::{DetectiveXError, Result};
use crate::transport::DetectiveUsbVariant;
use crate::types::{AcquisitionMode, COUNT_MASK, Polarity, ROI_BIT};

impl MockUsbTransport {
    fn find_first_roi(&self) -> (u32, u32) {
        let len = usize::try_from(self.gain.conversion_gain)
            .unwrap_or(usize::MAX)
            .min(PHA_VIEW_CHANNELS);
        let mut idx = 0;
        while idx < len {
            let word = self.buffers.pha_memory.get(idx).copied().unwrap_or(0);
            if (word & ROI_BIT) != 0 {
                let start = idx;
                while idx < len
                    && (self.buffers.pha_memory.get(idx).copied().unwrap_or(0) & ROI_BIT) != 0
                {
                    idx = idx.saturating_add(1);
                }
                let start_u32 = u32::try_from(start).unwrap_or(u32::MAX);
                let width_u32 = u32::try_from(idx.saturating_sub(start)).unwrap_or(u32::MAX);
                return (start_u32, width_u32);
            }
            idx = idx.saturating_add(1);
        }
        (0, 0)
    }

    fn handle_acq_cmd(&mut self, cmd: u16, tx: &[u8], args: &[u8]) -> Option<Result<Vec<u8>>> {
        let reply = match cmd {
            0x0083 => reply_u32(match self.acq.mode {
                AcquisitionMode::Pha => 0,
                AcquisitionMode::Sample => 1,
                AcquisitionMode::List => 2,
            }),
            0x0042 => {
                self.acq.mode = AcquisitionMode::Pha;
                reply_ok()
            }
            0x0044 => {
                self.acq.mode = AcquisitionMode::Sample;
                reply_ok()
            }
            0x01A8 => {
                self.acq.mode = AcquisitionMode::List;
                reply_ok()
            }
            0x018D => reply_u32(u32::from(self.identity.in_mca_mode)),
            0x00A5 => {
                self.acq.running = true;
                reply_ok()
            }
            0x00A9 => {
                self.acq.running = false;
                reply_ok()
            }
            0x005D => reply_u32(u32::from(self.acq.running)),
            0x0093 => reply_u32x4(
                self.acq.live_ticks,
                self.acq.true_ticks,
                u32::from(self.acq.running),
                self.hv_status_bits(),
            ),
            0x0002 => {
                for word in &mut self.buffers.pha_memory {
                    *word &= ROI_BIT;
                }
                self.acq.live_ticks = 0;
                self.acq.true_ticks = 0;
                reply_ok()
            }
            0x0003 => {
                self.buffers.pha_memory.fill(0);
                self.acq.live_ticks = 0;
                self.acq.true_ticks = 0;
                self.acq.live_preset_ticks = 0;
                self.acq.true_preset_ticks = 0;
                self.acq.integral_preset = 0;
                self.acq.peak_preset = 0;
                self.acq.list_preset = 0;
                reply_ok()
            }
            0x0004 => {
                self.acq.live_ticks = 0;
                self.acq.true_ticks = 0;
                reply_ok()
            }
            0x0005 => {
                for word in &mut self.buffers.pha_memory {
                    *word &= ROI_BIT;
                }
                reply_ok()
            }
            0x0006 => {
                self.acq.live_preset_ticks = 0;
                self.acq.true_preset_ticks = 0;
                self.acq.integral_preset = 0;
                self.acq.peak_preset = 0;
                self.acq.list_preset = 0;
                reply_ok()
            }
            0x0048 => {
                self.set_roi_bits(args, true);
                reply_ok()
            }
            0x0007 => {
                self.set_roi_bits(args, false);
                reply_ok()
            }
            0x0085 | 0x008C => {
                let (start, width) = self.find_first_roi();
                reply_u32x2(start, width)
            }
            0x014E => return Some(self.handle_set_data(tx, args)),
            0x00BB => self.handle_query_data(args),
            _ => return self.handle_acq_stats_list_cmd(cmd, args).map(Ok),
        };
        Some(Ok(reply))
    }

    fn handle_acq_stats_list_cmd(&mut self, cmd: u16, args: &[u8]) -> Option<Vec<u8>> {
        match cmd {
            0x002B => {
                let start = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(0);
                let chans = usize::try_from(read_u32_be(args, 4).unwrap_or(0)).unwrap_or(0);
                let val = read_u32_be(args, 8).unwrap_or(0);
                let end = start
                    .saturating_add(chans)
                    .min(self.buffers.pha_memory.len());
                if let Some(slice) = self.buffers.pha_memory.get_mut(start..end) {
                    slice.fill(val);
                }
                Some(reply_ok())
            }
            0x0079 => {
                let (start, chans) = self.window_args(args);
                let sum = self
                    .pha_slice(start, chans)
                    .fold(0_u32, |acc, word| acc.saturating_add(word & COUNT_MASK));
                Some(reply_u32(sum))
            }
            0x0086 => {
                let (start, chans) = self.window_args(args);
                let peak = self
                    .pha_slice(start, chans)
                    .map(|word| word & COUNT_MASK)
                    .max()
                    .unwrap_or(0);
                Some(reply_u32(peak))
            }
            0x0087 => {
                let (start, chans) = self.window_args(args);
                let mut best_ch = u32::try_from(start).unwrap_or(u32::MAX);
                let mut best_val = 0_u32;
                for (offset, word) in self.pha_slice(start, chans).enumerate() {
                    let count = word & COUNT_MASK;
                    if count > best_val {
                        best_val = count;
                        best_ch = u32::try_from(start.saturating_add(offset)).unwrap_or(u32::MAX);
                    }
                }
                Some(reply_u32(best_ch))
            }
            0x0144 => {
                let (start, chans) = self.window_args(args);
                let sum = self.pha_slice(start, chans).fold(0_u64, |acc, word| {
                    acc.saturating_add(u64::from(word & COUNT_MASK))
                });
                Some(reply_f32(u64_to_f32_lossy(sum)))
            }
            0x01AB => {
                self.buffers.list_fifo.clear();
                Some(reply_ok())
            }
            0x01A9 => {
                self.acq.list_preset = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x01AA => Some(reply_u32(self.acq.list_preset)),
            0x01AC => {
                self.acq.list_counter_enabled = true;
                Some(reply_ok())
            }
            0x01AD => {
                self.acq.list_counter_enabled = false;
                Some(reply_ok())
            }
            0x01AE => Some(reply_u32(u32::from(self.acq.list_counter_enabled))),
            0x01B0 => {
                self.acq.deadtime_extension = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x01B1 => Some(reply_u32(self.acq.deadtime_extension)),
            _ => None,
        }
    }

    fn handle_amp_cmd(&mut self, cmd: u16, args: &[u8]) -> Option<Vec<u8>> {
        match cmd {
            0x0035 => {
                self.gain.conversion_gain =
                    read_u32_be(args, 0).unwrap_or(self.gain.conversion_gain);
                Some(reply_ok())
            }
            0x0070 => Some(reply_u32(self.gain.conversion_gain)),
            0x0034 | 0x014C => {
                self.gain.coarse_gain = read_u32_be(args, 0).unwrap_or(self.gain.coarse_gain);
                Some(reply_ok())
            }
            0x006F => Some(reply_u32(self.gain.coarse_gain)),
            0x0036 | 0x014B => {
                self.gain.fine_gain_raw = read_u32_be(args, 0).unwrap_or(self.gain.fine_gain_raw);
                Some(reply_ok())
            }
            0x0071 => Some(reply_u32(self.gain.fine_gain_raw)),
            0x0037 => {
                self.gain.gain_polarity = Polarity::Negative;
                Some(reply_ok())
            }
            0x0038 => {
                self.gain.gain_polarity = Polarity::Positive;
                Some(reply_ok())
            }
            0x0072 => Some(reply_u32(u32::from(
                self.gain.gain_polarity == Polarity::Positive,
            ))),
            0x01A4 => {
                self.gain.fast_gain = read_u32_be(args, 0).unwrap_or(self.gain.fast_gain);
                Some(reply_ok())
            }
            0x01A5 => Some(reply_u32(self.gain.fast_gain)),
            0x004B => {
                self.shaping.shaping_risetime_raw =
                    read_u32_be(args, 0).unwrap_or(self.shaping.shaping_risetime_raw);
                Some(reply_ok())
            }
            0x008F => Some(reply_u32(self.shaping.shaping_risetime_raw)),
            0x004A => {
                self.shaping.shaping_flattop_raw =
                    read_u32_be(args, 0).unwrap_or(self.shaping.shaping_flattop_raw);
                Some(reply_ok())
            }
            0x008E => Some(reply_u32(self.shaping.shaping_flattop_raw)),
            0x0028 | 0x0029 => {
                if let Some(idx) = read_u32_be(args, 0) {
                    let signed = u32_to_i32_bits(idx).wrapping_sub(128_i32);
                    self.shaping.flattop_correction_raw = i32_to_u32_bits(signed);
                }
                Some(reply_ok())
            }
            0x0064 | 0x0065 => Some(reply_u32(self.shaping.flattop_correction_raw)),
            0x0030 => {
                self.shaping.collection_delay_raw =
                    read_u32_be(args, 0).unwrap_or(self.shaping.collection_delay_raw);
                Some(reply_ok())
            }
            0x006B => Some(reply_u32(self.shaping.collection_delay_raw)),
            0x0016 => {
                self.gain.optimize_needed = true;
                Some(reply_ok())
            }
            0x000D => {
                self.gain.optimize_needed = false;
                Some(reply_ok())
            }
            0x0040 => {
                self.gain.lld = read_u32_be(args, 0).unwrap_or(self.gain.lld);
                Some(reply_ok())
            }
            0x0081 => Some(reply_u32(self.gain.lld)),
            0x0058 => {
                self.gain.uld = read_u32_be(args, 0).unwrap_or(self.gain.uld);
                Some(reply_ok())
            }
            0x009D => Some(reply_u32(self.gain.uld)),
            _ => None,
        }
    }

    fn handle_audio_cal_nuclide_cmd(
        &mut self,
        cmd: u16,
        args: &[u8],
        min_str_len: usize,
    ) -> Option<Vec<u8>> {
        match cmd {
            0x0131 => {
                self.audio_cal.headphone_vol =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.headphone_vol);
                Some(reply_ok())
            }
            0x0132 => Some(reply_u32(self.audio_cal.headphone_vol)),
            0x0133 | 0x0136 | 0x013C | 0x015E => Some(reply_string("0 3", min_str_len)),
            0x0134 => {
                self.audio_cal.speaker_vol =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.speaker_vol);
                Some(reply_ok())
            }
            0x0135 => Some(reply_u32(self.audio_cal.speaker_vol)),
            0x0137 => {
                self.audio_cal.clicker_enabled = true;
                Some(reply_ok())
            }
            0x0138 => {
                self.audio_cal.clicker_enabled = false;
                Some(reply_ok())
            }
            0x0139 => Some(reply_u32(u32::from(self.audio_cal.clicker_enabled))),
            0x013A => {
                self.audio_cal.clicker_sens =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.clicker_sens);
                Some(reply_ok())
            }
            0x013B => Some(reply_u32(self.audio_cal.clicker_sens)),
            0x01B2 => {
                self.audio_cal.aux_threshold =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.aux_threshold);
                Some(reply_ok())
            }
            0x01B3 => Some(reply_u32(self.audio_cal.aux_threshold)),
            0x01B4..=0x01B8 => Some(reply_string("0", min_str_len)),
            0x0157 => Some(reply_u32(self.audio_cal.cal_mode)),
            0x0159 => {
                self.audio_cal.cal_auto_enabled = true;
                Some(reply_ok())
            }
            0x015A => {
                self.audio_cal.cal_auto_enabled = false;
                Some(reply_ok())
            }
            0x015B => Some(reply_u32(u32::from(self.audio_cal.cal_auto_enabled))),
            0x015C => Some(reply_u32(self.audio_cal.cal_interval)),
            0x015D => {
                self.audio_cal.cal_interval =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.cal_interval);
                Some(reply_ok())
            }
            _ => self.handle_nuclide_cmd(cmd, args, min_str_len),
        }
    }

    fn handle_clock_appdata_cmd(
        &mut self,
        cmd: u16,
        args: &[u8],
        min_str_len: usize,
    ) -> Option<Vec<u8>> {
        match cmd {
            0x002D => {
                self.clock_sample.date = (
                    read_u32_be(args, 0).unwrap_or(self.clock_sample.date.0) & 0xFF,
                    read_u32_be(args, 4).unwrap_or(self.clock_sample.date.1) & 0xFF,
                    read_u32_be(args, 8).unwrap_or(self.clock_sample.date.2) & 0xFF,
                );
                Some(reply_ok())
            }
            0x002E => {
                self.clock_sample.date_start = (
                    read_u32_be(args, 0).unwrap_or(self.clock_sample.date_start.0) & 0xFF,
                    read_u32_be(args, 4).unwrap_or(self.clock_sample.date_start.1) & 0xFF,
                    read_u32_be(args, 8).unwrap_or(self.clock_sample.date_start.2) & 0xFF,
                );
                Some(reply_ok())
            }
            0x0053 => {
                self.clock_sample.time = (
                    read_u32_be(args, 0).unwrap_or(self.clock_sample.time.0),
                    read_u32_be(args, 4).unwrap_or(self.clock_sample.time.1),
                    read_u32_be(args, 8).unwrap_or(self.clock_sample.time.2),
                );
                Some(reply_ok())
            }
            0x0054 => {
                self.clock_sample.time_start = (
                    read_u32_be(args, 0).unwrap_or(self.clock_sample.time_start.0),
                    read_u32_be(args, 4).unwrap_or(self.clock_sample.time_start.1),
                    read_u32_be(args, 8).unwrap_or(self.clock_sample.time_start.2),
                );
                Some(reply_ok())
            }
            0x0068 => Some(reply_u32x3(
                self.clock_sample.date.0,
                self.clock_sample.date.1,
                self.clock_sample.date.2,
            )),
            0x0069 => Some(reply_u32x3(
                self.clock_sample.date_start.0,
                self.clock_sample.date_start.1,
                self.clock_sample.date_start.2,
            )),
            0x0098 => Some(reply_u32x3(
                self.clock_sample.time.0,
                self.clock_sample.time.1,
                self.clock_sample.time.2,
            )),
            0x0099 => Some(reply_u32x3(
                self.clock_sample.time_start.0,
                self.clock_sample.time_start.1,
                self.clock_sample.time_start.2,
            )),
            0x002C => {
                let (key, val) = parse_two_cstrs(args);
                self.clock_sample.app_data.insert(key, val);
                Some(reply_ok())
            }
            0x0067 => {
                let key = parse_cstr(args);
                let val = self
                    .clock_sample
                    .app_data
                    .get(&key)
                    .map_or("", String::as_str);
                Some(reply_string(val, min_str_len))
            }
            0x00DC => Some(reply_u32(self.clock_sample.stored_spectrum_count)),
            0x00DD => {
                self.clock_sample.stored_spectrum_count = 0;
                Some(reply_ok())
            }
            0x00DF => {
                self.clock_sample.stored_spectrum_count =
                    self.clock_sample.stored_spectrum_count.saturating_add(1);
                Some(reply_ok())
            }
            _ => None,
        }
    }

    fn handle_cooler_dose_cmd(
        &mut self,
        cmd: u16,
        args: &[u8],
        min_str_len: usize,
    ) -> Option<Vec<u8>> {
        match cmd {
            0x0168 => {
                self.cooler.cooler_enabled = true;
                if let Some(slot) = self.cooler.cooler_status_bytes.get_mut(0x65) {
                    *slot = 1;
                }
                if let Some(slot) = self.cooler.vmon3_bytes.get_mut(0x10) {
                    *slot = 1;
                }
                Some(reply_ok())
            }
            0x0169 => {
                self.cooler.cooler_enabled = false;
                if let Some(slot) = self.cooler.cooler_status_bytes.get_mut(0x65) {
                    *slot = 0;
                }
                if let Some(slot) = self.cooler.vmon3_bytes.get_mut(0x10) {
                    *slot = 0;
                }
                Some(reply_ok())
            }
            0x0167 => Some(reply_u32(u32::from(self.cooler.cooler_enabled))),
            0x015F => {
                self.cooler.cooler_setpoint =
                    read_u32_be(args, 0).unwrap_or(self.cooler.cooler_setpoint);
                let milli = u32_to_i32_bits(self.cooler.cooler_setpoint.saturating_mul(1_000));
                put_i32_be(&mut self.cooler.cooler_status_bytes, 0x56, milli);
                Some(reply_ok())
            }
            0x01A7 => {
                self.cooler.cooler_drive_mv =
                    read_u32_be(args, 0).unwrap_or(self.cooler.cooler_drive_mv);
                let drive_i32 = u32_to_i32_bits(self.cooler.cooler_drive_mv);
                put_i32_be(&mut self.cooler.cooler_status_bytes, 0x2E, drive_i32);
                put_i32_be(&mut self.cooler.vmon3_bytes, 0x06, drive_i32);
                Some(reply_ok())
            }
            0x0189 => Some(reply_string(&self.cooler.cooler_status_text, min_str_len)),
            0x018A => {
                self.cooler.cooler_status_text = parse_cstr(args);
                Some(reply_ok())
            }
            0x0194 => Some(reply_u32(self.cooler.cooler_controller)),
            0x0195 => {
                self.cooler.cooler_controller =
                    read_u32_be(args, 0).unwrap_or(self.cooler.cooler_controller);
                Some(reply_ok())
            }
            0x0196 => Some(reply_string("CRYOCOOLER", min_str_len)),
            0x019A | 0x0160 => Some(reply_string("0", min_str_len)),
            0x01BB => Some(reply_string(&self.cooler.cooler_version, min_str_len)),
            0x00FC => Some(reply_f32(self.cooler.detector_temp_k)),
            0x0158 => Some(reply_string("VMON_OK", min_str_len)),
            0x01CB => match read_u32_be(args, 0).unwrap_or(9) {
                3 => Some(reply_raw_struct(&self.cooler.vmon3_bytes)),
                9 | 10 => Some(reply_raw_struct(&self.cooler.cooler_status_bytes)),
                _ => Some(reply_err(0x83, 0x80)),
            },
            0x0193 => Some(reply_string(
                "500 490 12 3 0 42 0.15 420 1 0 0 0 0",
                min_str_len,
            )),
            0x01CC => Some(reply_raw_struct(&self.cooler.hprds_bytes)),
            0x0066 => {
                let idx = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(usize::MAX);
                let allow_crm3 = matches!(
                    self.identity.variant,
                    DetectiveUsbVariant::DetectiveX | DetectiveUsbVariant::DetectiveXBoard
                );
                if idx == 3 && !allow_crm3 {
                    Some(reply_err(0x83, 0x80))
                } else if let Some(&val) = self.cooler.crm_values.get(idx) {
                    Some(reply_u32(val))
                } else {
                    Some(reply_err(0x83, 0x80))
                }
            }
            0x014A | 0x0162..=0x0166 => Some(reply_f32(self.cooler.dose_rate)),
            0x014F => {
                self.cooler.dose_max = read_f32_be(args, 0).unwrap_or(self.cooler.dose_max);
                Some(reply_ok())
            }
            0x0150 => Some(reply_f32(self.cooler.dose_max)),
            0x0180 => Some(reply_u32(self.cooler.neutron_count)),
            0x01C1 => Some(reply_f32(self.cooler.neutron_hv)),
            0x01C2 => Some(reply_f32(self.cooler.neutron_temp)),
            0x016A => Some(reply_u32(self.cooler.battery_life)),
            0x01BC => Some(reply_string(&self.cooler.gps_string, min_str_len)),
            _ => None,
        }
    }

    pub(super) fn handle_fs_command(
        &mut self,
        tx: &[u8],
        expected_rx_len: usize,
    ) -> Result<Vec<u8>> {
        let [c0, c1, l0, l1, args @ ..] = tx else {
            return Err(DetectiveXError::Protocol(format!(
                "USB FS command shorter than 4-byte header ({} bytes)",
                tx.len()
            )));
        };
        let cmd = u16::from_le_bytes([*c0, *c1]);
        let wire_rx_len = usize::from(u16::from_le_bytes([*l0, *l1]));
        let min_str_len = expected_rx_len.max(2).max(wire_rx_len);

        let mut final_reply = if let Some(res) = self.handle_acq_cmd(cmd, tx, args) {
            res?
        } else if let Some(reply) = self
            .handle_identity_cmd(cmd, args, min_str_len)
            .or_else(|| self.handle_hv_cmd(cmd, args, min_str_len))
            .or_else(|| self.handle_amp_cmd(cmd, args))
            .or_else(|| self.handle_pz_blr_gate_cmd(cmd, args, min_str_len))
            .or_else(|| self.handle_timers_presets_cmd(cmd, args))
            .or_else(|| self.handle_stab_cmd(cmd, args))
            .or_else(|| self.handle_cooler_dose_cmd(cmd, args, min_str_len))
            .or_else(|| self.handle_audio_cal_nuclide_cmd(cmd, args, min_str_len))
            .or_else(|| self.handle_clock_appdata_cmd(cmd, args, min_str_len))
            .or_else(|| self.handle_sample_cmd(cmd, args))
        {
            reply
        } else if matches!(
            cmd,
            0x0001
                | 0x0026
                | 0x0043
                | 0x00A6
                | 0x00A7
                | 0x00AA
                | 0x00E4
                | 0x00E6..=0x00E8
                | 0x014D
                | 0x016B
                | 0x017B
                | 0x017E
                | 0x018B
                | 0x018C
                | 0x019C
                | 0x01A6
                | 0x01BF
                | 0x01C0
                | 0x01CD..=0x01D0
        ) {
            reply_ok()
        } else {
            // Unknown opcode -> ORTEC invalid command rejection (0x83, 0x85)
            reply_err(0x83, 0x85)
        };

        if expected_rx_len > 0 && final_reply.len() > expected_rx_len {
            final_reply.truncate(expected_rx_len);
        }
        Ok(final_reply)
    }

    fn handle_hv_cmd(&mut self, cmd: u16, args: &[u8], min_str_len: usize) -> Option<Vec<u8>> {
        match cmd {
            0x0015 => {
                self.hv.enabled = true;
                Some(reply_ok())
            }
            0x000C => {
                self.hv.enabled = false;
                Some(reply_ok())
            }
            0x003B => {
                self.hv.target_volts = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0076 | 0x0077 => Some(reply_u32x2(self.hv_actual_volts(), self.hv_status_bits())),
            0x0078 => Some(reply_u32x2(self.hv.target_volts, self.hv_status_bits())),
            0x00F4 | 0x012D => {
                self.hv.polarity = if read_u32_be(args, 0).unwrap_or(1) != 0 {
                    Polarity::Positive
                } else {
                    Polarity::Negative
                };
                Some(reply_ok())
            }
            0x00D1 => Some(reply_u32(u32::from(self.hv.polarity == Polarity::Positive))),
            0x00D2 => Some(reply_u32(self.hv.health)),
            0x00D3 => {
                self.hv.health = 0;
                Some(reply_ok())
            }
            0x00D7 => Some(reply_string(&self.hv.recommend, min_str_len)),
            0x00F3 => {
                self.hv.recommend = parse_cstr(args);
                Some(reply_ok())
            }
            0x0155 => {
                let first = read_u32_be(args, 0).unwrap_or(0);
                let second = read_u32_be(args, 4).unwrap_or(0);
                self.hv.calibration = (first, second);
                Some(reply_ok())
            }
            0x0156 => {
                let idx = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_u32(if idx == 0 {
                    self.hv.calibration.0
                } else {
                    self.hv.calibration.1
                }))
            }
            0x004C => {
                self.hv.shutdown_mode = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x004D | 0x004E | 0x00D6 => {
                self.hv.shutdown_mode = u32::from(cmd);
                Some(reply_ok())
            }
            0x0091 => Some(reply_u32(u32::from(self.hv.shutdown_actual))),
            0x00F9 => {
                self.hv.shutdown_temp_c = read_f32_be(args, 0).unwrap_or(-160.0);
                Some(reply_ok())
            }
            0x00FA => Some(reply_f32(self.hv.shutdown_temp_c)),
            0x0113 => {
                self.hv.dim = true;
                Some(reply_ok())
            }
            0x0114 => {
                self.hv.dim = false;
                Some(reply_ok())
            }
            0x0115 => Some(reply_u32(u32::from(self.hv.dim))),
            _ => None,
        }
    }

    fn handle_identity_cmd(
        &mut self,
        cmd: u16,
        args: &[u8],
        min_str_len: usize,
    ) -> Option<Vec<u8>> {
        match cmd {
            0x039E => Some(reply_u32x4(
                self.identity.feature_mask[0],
                self.identity.feature_mask[1],
                self.identity.feature_mask[2],
                self.identity.feature_mask[3],
            )),
            0x009E => Some(reply_string(&self.identity.version, min_str_len)),
            0x009F => Some(reply_string(&self.identity.logic_version, min_str_len)),
            0x0092 => Some(reply_string(&self.identity.serial, min_str_len)),
            0x004F => {
                self.identity.serial = parse_cstr(args);
                Some(reply_ok())
            }
            0x00D4 => {
                self.identity.detector_serial = parse_cstr(args);
                Some(reply_ok())
            }
            0x00D5 => Some(reply_string(&self.identity.detector_serial, min_str_len)),
            0x00F7 => {
                self.identity.detector_model = parse_cstr(args);
                Some(reply_ok())
            }
            0x00F8 => Some(reply_string(&self.identity.detector_model, min_str_len)),
            0x0109 => Some(reply_string(&self.identity.detector_version, min_str_len)),
            0x0061 => Some(reply_string("DET_CFG_OK", min_str_len)),
            _ => None,
        }
    }

    fn handle_nuclide_cmd(&mut self, cmd: u16, args: &[u8], min_str_len: usize) -> Option<Vec<u8>> {
        match cmd {
            0x00C5..=0x00CF => {
                let idx = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(usize::MAX);
                let text = self
                    .audio_cal
                    .nuclide_isotopes
                    .get(idx)
                    .map_or("Cs-137", String::as_str);
                Some(reply_string(text, min_str_len))
            }
            0x00D0 => {
                self.audio_cal.nuclide_isotopes.clear();
                Some(reply_ok())
            }
            0x0145 => Some(reply_string("ID-3.0", min_str_len)),
            0x0146 => Some(reply_f32x3(
                self.audio_cal.nuclide_line_id.0,
                self.audio_cal.nuclide_line_id.1,
                self.audio_cal.nuclide_line_id.2,
            )),
            0x0147 => Some(reply_u32(1)),
            0x0148 => Some(reply_f32x3(
                self.audio_cal.nuclide_integral_id.0,
                self.audio_cal.nuclide_integral_id.1,
                self.audio_cal.nuclide_integral_id.2,
            )),
            0x0149 => Some(reply_f32x3(
                self.audio_cal.nuclide_ratio_id.0,
                self.audio_cal.nuclide_ratio_id.1,
                self.audio_cal.nuclide_ratio_id.2,
            )),
            0x016C => {
                let idx = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(usize::MAX);
                let line = self
                    .audio_cal
                    .nuclide_report
                    .get(idx)
                    .map_or("", String::as_str);
                Some(reply_string(line, min_str_len))
            }
            0x016D => {
                if args.len() < 4 {
                    Some(reply_err(0x83, 0x80))
                } else {
                    let count =
                        u32::try_from(self.audio_cal.nuclide_report.len()).unwrap_or(u32::MAX);
                    Some(reply_u32(count))
                }
            }
            0x01A1 => {
                let count =
                    u32::try_from(self.audio_cal.nuclide_isotopes.len()).unwrap_or(u32::MAX);
                Some(reply_u32(count))
            }
            0x01A2 => {
                let idx = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(usize::MAX);
                let iso = self
                    .audio_cal
                    .nuclide_isotopes
                    .get(idx)
                    .map_or("", String::as_str);
                Some(reply_string(iso, min_str_len))
            }
            0x01C9 => {
                self.audio_cal.nuclide_id_mode =
                    read_u32_be(args, 0).unwrap_or(self.audio_cal.nuclide_id_mode);
                Some(reply_ok())
            }
            0x01CA => Some(reply_u32(self.audio_cal.nuclide_id_mode)),
            _ => None,
        }
    }

    fn handle_pz_blr_gate_cmd(
        &mut self,
        cmd: u16,
        args: &[u8],
        min_str_len: usize,
    ) -> Option<Vec<u8>> {
        match cmd {
            0x0046 => {
                self.pz.value = read_u32_be(args, 0).unwrap_or(self.pz.value);
                Some(reply_ok())
            }
            0x0089 => Some(reply_u32x2(u32::from(self.pz.auto_enabled), self.pz.value)),
            0x0018 | 0x00A8 => {
                self.pz.auto_enabled = true;
                Some(reply_ok())
            }
            0x000E | 0x00AB => {
                self.pz.auto_enabled = false;
                Some(reply_ok())
            }
            0x0019 => {
                self.pz.needed = true;
                Some(reply_ok())
            }
            0x000F => {
                self.pz.needed = false;
                Some(reply_ok())
            }
            0x0130 => {
                self.pz.auto_enabled = read_u32_be(args, 0).unwrap_or(0) != 0;
                Some(reply_ok())
            }
            0x0047 => {
                self.pz.delay = read_u32_be(args, 0).unwrap_or(0) != 0;
                Some(reply_ok())
            }
            0x008B => Some(reply_u32(u32::from(self.pz.delay))),
            0x0027 => {
                self.shaping.blr_raw = read_u32_be(args, 0).unwrap_or(self.shaping.blr_raw);
                Some(reply_ok())
            }
            0x0060 => Some(reply_u32(self.shaping.blr_raw)),
            0x0013 => {
                self.shaping.blr_auto_enabled = true;
                Some(reply_ok())
            }
            0x000A => {
                self.shaping.blr_auto_enabled = false;
                Some(reply_ok())
            }
            0x005F => Some(reply_u32(u32::from(self.shaping.blr_auto_enabled))),
            0x012A => {
                self.shaping.lfr_enabled = true;
                Some(reply_ok())
            }
            0x012B => {
                self.shaping.lfr_enabled = false;
                Some(reply_ok())
            }
            0x012C => Some(reply_u32(u32::from(self.shaping.lfr_enabled))),
            0x00EF => {
                "OFF".clone_into(&mut self.shaping.gate_mode);
                Some(reply_ok())
            }
            0x00F0 => {
                "COI".clone_into(&mut self.shaping.gate_mode);
                Some(reply_ok())
            }
            0x00F1 => {
                "ANT".clone_into(&mut self.shaping.gate_mode);
                Some(reply_ok())
            }
            0x0116 => {
                "INH".clone_into(&mut self.shaping.gate_mode);
                Some(reply_ok())
            }
            0x00F2 => Some(reply_string(&self.shaping.gate_mode, min_str_len)),
            0x00B7 => {
                self.shaping.gate_route = true;
                Some(reply_ok())
            }
            0x00B8 => {
                self.shaping.gate_route = false;
                Some(reply_ok())
            }
            0x00B9 => Some(reply_u32(u32::from(self.shaping.gate_route))),
            _ => None,
        }
    }

    fn handle_query_data(&self, args: &[u8]) -> Vec<u8> {
        // Full-Speed QueryData readout used by original PID 0x0010 Detective
        let start = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(0);
        let chans = usize::try_from(read_u32_be(args, 4).unwrap_or(0)).unwrap_or(0);
        let mut buf = Vec::with_capacity(chans.saturating_mul(4).saturating_add(4));
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]); // [mac, mic, pad2]
        let src = match self.acq.mode {
            AcquisitionMode::Sample => &self.buffers.sample_waveform,
            AcquisitionMode::Pha | AcquisitionMode::List => &self.buffers.pha_memory,
        };
        for idx_off in 0..chans {
            let word = start
                .checked_add(idx_off)
                .and_then(|idx| src.get(idx))
                .copied()
                .unwrap_or(0);
            buf.extend_from_slice(&word.to_le_bytes());
        }
        buf
    }

    fn handle_sample_cmd(&mut self, cmd: u16, args: &[u8]) -> Option<Vec<u8>> {
        match cmd {
            0x0031 => {
                self.clock_sample.sample_delay = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x006C => Some(reply_u32(self.clock_sample.sample_delay)),
            0x003D => {
                self.clock_sample.sample_length = read_u32_be(args, 0).unwrap_or(256);
                Some(reply_ok())
            }
            0x007C => Some(reply_u32(self.clock_sample.sample_length)),
            0x0049 => {
                self.clock_sample.sample_roi = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x008D => Some(reply_u32(self.clock_sample.sample_roi)),
            0x0050 => {
                self.clock_sample.sample_threshold_neg =
                    u32_to_i32_bits(read_u32_be(args, 0).unwrap_or(0));
                Some(reply_ok())
            }
            0x0051 => {
                self.clock_sample.sample_threshold_pos = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0052 => {
                self.clock_sample.sample_threshold_raw =
                    u32_to_i32_bits(read_u32_be(args, 0).unwrap_or(0));
                Some(reply_ok())
            }
            0x0094 => Some(reply_u32(u32::from(
                self.clock_sample.sample_threshold_auto,
            ))),
            0x0095 => Some(reply_u32(i32_to_u32_bits(
                self.clock_sample.sample_threshold_neg,
            ))),
            0x0096 => Some(reply_u32(self.clock_sample.sample_threshold_pos)),
            0x0097 => Some(reply_u32x2(
                u32::from(self.clock_sample.sample_threshold_auto),
                i32_to_u32_bits(self.clock_sample.sample_threshold_raw),
            )),
            0x001B => {
                self.clock_sample.sample_threshold_auto = true;
                Some(reply_ok())
            }
            0x0011 => {
                self.clock_sample.sample_threshold_auto = false;
                Some(reply_ok())
            }
            0x0055 => {
                self.clock_sample.sample_trigger = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x00BA => Some(reply_u32(self.clock_sample.sample_trigger)),
            _ => None,
        }
    }

    fn handle_set_data(&mut self, tx: &[u8], args: &[u8]) -> Result<Vec<u8>> {
        // SET_DATA (260 B fixed TX: hdr4 + start_be + chans_be + 62*be32)
        if tx.len() < 12 {
            return Err(DetectiveXError::Protocol(
                "SetData (0x014E) TX too short".to_owned(),
            ));
        }
        let start = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(0);
        let chans = usize::try_from(read_u32_be(args, 4).unwrap_or(0)).unwrap_or(0);
        if chans > 62 || chans.saturating_mul(4).saturating_add(8) > args.len() {
            return Ok(reply_err(0x83, 0x80));
        }
        for idx_off in 0..chans {
            if let Some(slot) = start
                .checked_add(idx_off)
                .and_then(|idx| self.buffers.pha_memory.get_mut(idx))
            {
                let byte_off = idx_off.saturating_mul(4).saturating_add(8);
                *slot = read_u32_be(args, byte_off).unwrap_or(0);
            }
        }
        Ok(reply_ok())
    }

    fn handle_stab_cmd(&mut self, cmd: u16, args: &[u8]) -> Option<Vec<u8>> {
        match cmd {
            0x0014 => {
                self.stab.gain_stab_enabled = true;
                Some(reply_ok())
            }
            0x000B => {
                self.stab.gain_stab_enabled = false;
                Some(reply_ok())
            }
            0x001E => {
                self.stab.gain_stab_adj = 0;
                Some(reply_ok())
            }
            0x0074 => Some(reply_u32(u32::from(self.stab.gain_stab_enabled))),
            0x0032 => {
                self.stab.gain_stab_adj = u32_to_i32_bits(read_u32_be(args, 0).unwrap_or(0));
                Some(reply_ok())
            }
            0x006D => Some(reply_u32(i32_to_u32_bits(self.stab.gain_stab_adj))),
            0x0033 => {
                self.stab.gain_stab_channel = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x006E => Some(reply_u32(self.stab.gain_stab_channel)),
            0x0039 => {
                self.stab.gain_stab_preset = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0073 => Some(reply_u32(self.stab.gain_stab_preset)),
            0x003A => {
                self.stab.gain_stab_width = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0075 => Some(reply_u32(self.stab.gain_stab_width)),
            0x001C => {
                self.stab.zero_stab_enabled = true;
                Some(reply_ok())
            }
            0x0012 => {
                self.stab.zero_stab_enabled = false;
                Some(reply_ok())
            }
            0x001F => {
                self.stab.zero_stab_adj = 0;
                Some(reply_ok())
            }
            0x00A3 => Some(reply_u32(u32::from(self.stab.zero_stab_enabled))),
            0x0059 => {
                self.stab.zero_stab_adj = u32_to_i32_bits(read_u32_be(args, 0).unwrap_or(0));
                Some(reply_ok())
            }
            0x00A0 => Some(reply_u32(i32_to_u32_bits(self.stab.zero_stab_adj))),
            0x005A => {
                self.stab.zero_stab_channel = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x00A1 => Some(reply_u32(self.stab.zero_stab_channel)),
            0x005B => {
                self.stab.zero_stab_preset = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x00A2 => Some(reply_u32(self.stab.zero_stab_preset)),
            0x005C => {
                self.stab.zero_stab_width = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x00A4 => Some(reply_u32(self.stab.zero_stab_width)),
            0x0100 => {
                self.stab.peak_align_mode = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0101 => Some(reply_u32x2(
                self.stab.peak_align_mode,
                self.stab.peak_align_value,
            )),
            _ => None,
        }
    }

    fn handle_timers_presets_cmd(&mut self, cmd: u16, args: &[u8]) -> Option<Vec<u8>> {
        match cmd {
            0x003E => {
                self.acq.live_ticks = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x007D => Some(reply_u32(self.acq.live_ticks)),
            0x003F => {
                self.acq.live_preset_ticks = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x007F => Some(reply_u32(self.acq.live_preset_ticks)),
            0x0080 => Some(reply_u32(
                self.acq
                    .live_preset_ticks
                    .saturating_sub(self.acq.live_ticks),
            )),
            0x0056 => {
                self.acq.true_ticks = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x009A => Some(reply_u32(self.acq.true_ticks)),
            0x0057 => {
                self.acq.true_preset_ticks = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x009B => Some(reply_u32(self.acq.true_preset_ticks)),
            0x009C => Some(reply_u32(
                self.acq
                    .true_preset_ticks
                    .saturating_sub(self.acq.true_ticks),
            )),
            0x003C => {
                self.acq.integral_preset = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x007A | 0x007B => Some(reply_u32(self.acq.integral_preset)),
            0x0045 => {
                self.acq.peak_preset = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_ok())
            }
            0x0088 => Some(reply_u32(self.acq.peak_preset)),
            0x0017 => {
                self.acq.overflow_preset = true;
                Some(reply_ok())
            }
            0x00B4 => {
                self.acq.overflow_preset = false;
                Some(reply_ok())
            }
            0x00B5 => Some(reply_u32(u32::from(self.acq.overflow_preset))),
            0x00E2 => {
                let val = read_f32_be(args, 0).unwrap_or(0.0);
                let slot = read_u32_be(args, 4).unwrap_or(20);
                self.acq.mda_presets.insert(slot, val);
                Some(reply_ok())
            }
            0x00E3 => {
                let slot = read_u32_be(args, 0).unwrap_or(20);
                self.acq.mda_presets.remove(&slot);
                Some(reply_ok())
            }
            0x00E5 | 0x00E9 => {
                let slot = read_u32_be(args, 0).unwrap_or(0);
                Some(reply_f32(
                    self.acq.mda_presets.get(&slot).copied().unwrap_or(0.0),
                ))
            }
            0x00EA => {
                self.acq.uncertainty_preset = read_f32_be(args, 0).unwrap_or(0.0);
                Some(reply_ok())
            }
            0x00EB | 0x00EE => Some(reply_f32(self.acq.uncertainty_preset)),
            0x00EC => {
                let start = read_u32_be(args, 0).unwrap_or(0);
                let width = read_u32_be(args, 4).unwrap_or(0);
                self.acq.uncertainty_roi = (start, width);
                Some(reply_ok())
            }
            0x00ED => Some(reply_u32x2(
                self.acq.uncertainty_roi.0,
                self.acq.uncertainty_roi.1,
            )),
            _ => None,
        }
    }

    const fn hv_actual_volts(&self) -> u32 {
        if let Some(volts) = self.hv.actual_override {
            return volts;
        }
        if self.hv.enabled {
            self.hv.target_volts
        } else {
            0
        }
    }

    fn hv_status_bits(&self) -> u32 {
        let mut bits = 0_u32;
        if self.hv.polarity == Polarity::Negative {
            bits |= 0x01; // bit 0: 0 = positive, 1 = negative
        }
        if !self.hv.shutdown_actual {
            bits |= 0x02; // bit 1: active-low overload (1 = normal, 0 = overload)
        }
        if self.hv.enabled {
            bits |= 0x04; // bit 2: 1 = HV enabled
        }
        bits
    }

    fn pha_slice(&self, start: usize, chans: usize) -> impl Iterator<Item = u32> + '_ {
        let begin = start.min(self.buffers.pha_memory.len());
        let end = begin
            .saturating_add(chans)
            .min(self.buffers.pha_memory.len());
        self.buffers
            .pha_memory
            .get(begin..end)
            .unwrap_or(&[])
            .iter()
            .copied()
    }

    fn set_roi_bits(&mut self, args: &[u8], set: bool) {
        let start = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(0);
        let chans =
            usize::try_from(read_u32_be(args, 4).unwrap_or(self.gain.conversion_gain)).unwrap_or(0);
        let end = start
            .saturating_add(chans)
            .min(self.buffers.pha_memory.len());
        if let Some(slice) = self.buffers.pha_memory.get_mut(start..end) {
            for word in slice {
                if set {
                    *word |= ROI_BIT;
                } else {
                    *word &= COUNT_MASK;
                }
            }
        }
    }

    fn window_args(&self, args: &[u8]) -> (usize, usize) {
        let start = usize::try_from(read_u32_be(args, 0).unwrap_or(0)).unwrap_or(0);
        let chans =
            usize::try_from(read_u32_be(args, 4).unwrap_or(self.gain.conversion_gain)).unwrap_or(0);
        (start, chans)
    }
}
