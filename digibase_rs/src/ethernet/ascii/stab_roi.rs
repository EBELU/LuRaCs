use crate::ascii_common::{
    ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG, ERR_MICRO_STAB_ACTIVE, ERR_MICRO_WRONG_ARGS, ParsedLine,
    format_a, format_bool, format_c, format_d, format_f, format_g, format_j, format_long,
    format_ulong2, format_ulong4, parse_u16_arg, parse_u32_arg, scan_next_roi, validate_arities,
};
use crate::error::Result;
use crate::ethernet::DigiBaseE;
use crate::ethernet::protocol::{read_reg_u16, write_reg_u16};
use crate::ethernet::registers::{
    CTRL_GAIN_STAB_ENABLE, CTRL_ZERO_STAB_ENABLE, REG_CONTROL, REG_CONV_GAIN, REG_GAIN_STAB_MAX,
    REG_GAIN_STAB_MID, REG_GAIN_STAB_MIN, REG_ZERO_STAB_MAX, REG_ZERO_STAB_MID, REG_ZERO_STAB_MIN,
    conv_gain_reg_to_channels, stabilizer_width_from_bounds, stabilizer_window_to_bounds,
};
use crate::transport::EthernetTransport;
use crate::types::{AsciiResponse, RetryPolicy};

use super::ETHERNET_FEATURES;
use super::helpers::{expect_0_args, map_client_err, parse_1_i16, parse_1_u16, parse_2_u16};
use super::table::{RoiCmd, SessionCmd, StabCmd};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpectrumStatKind {
    Integral,
    Peak,
    PeakChannel,
}

impl<T: EthernetTransport> DigiBaseE<T> {
    pub(super) async fn dispatch_roi(
        &self,
        cmd: RoiCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            RoiCmd::SetRoi => {
                let (start, len) = match parse_2_u16(line) {
                    Ok(pair) => pair,
                    Err(resp) => return Ok(resp),
                };
                match self.rois().set_range(start, len).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            RoiCmd::ClearRoi => self.handle_clear_roi(line).await,
            RoiCmd::ShowRoi => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mask = self.rois().read_all().await?;
                let (start, width, next) = scan_next_roi(&mask.channels, 0);
                self.inner.lock().await.roi_cursor = next;
                Ok(AsciiResponse::ok(Some(format_d(start, width))))
            }
            RoiCmd::ShowNext => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mask = self.rois().read_all().await?;
                let cursor = self.inner.lock().await.roi_cursor;
                let (start, width, next) = scan_next_roi(&mask.channels, cursor);
                self.inner.lock().await.roi_cursor = next;
                Ok(AsciiResponse::ok(Some(format_d(start, width))))
            }
            RoiCmd::SetData => self.handle_set_data(line).await,
            RoiCmd::ShowIntegral => {
                self.handle_show_spectrum_stat(line, SpectrumStatKind::Integral)
                    .await
            }
            RoiCmd::ShowPeak => {
                self.handle_show_spectrum_stat(line, SpectrumStatKind::Peak)
                    .await
            }
            RoiCmd::ShowPeakChannel => {
                self.handle_show_spectrum_stat(line, SpectrumStatKind::PeakChannel)
                    .await
            }
        }
    }

    pub(super) async fn dispatch_session(
        &self,
        cmd: SessionCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            SessionCmd::ShowConfiguration => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let conv = self.amp().conversion_gain().await?;
                let mut body = format!("0204800001{conv:05}");
                for _ in 0_i32..75_i32 {
                    body.push('0');
                }
                Ok(AsciiResponse::ok(Some(format_j(&body))))
            }
            SessionCmd::ShowConfigurationMask => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_ulong2(
                    "CONF_MASK",
                    0x7FFF_FFFF,
                    0x8000_0000,
                ))))
            }
            SessionCmd::ShowFeatures => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_ulong4(
                    "FEATURES",
                    ETHERNET_FEATURES,
                ))))
            }
            SessionCmd::ShowDevice | SessionCmd::ShowSegment => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_a(1))))
            }
            SessionCmd::ShowRadix => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_f("BIN"))))
            }
            SessionCmd::ShowRemote => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_bool(false))))
            }
            SessionCmd::ShowNai => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_bool(true))))
            }
            SessionCmd::ShowRateZdt | SessionCmd::ShowTriggerSpecial => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_a(0))))
            }
            SessionCmd::SetWindow => self.handle_set_window(line).await,
            SessionCmd::ShowWindow => self.handle_show_window(line).await,
        }
    }

    pub(super) async fn dispatch_stab(
        &self,
        cmd: StabCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            StabCmd::EnableGainStab | StabCmd::DisableGainStab => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.stabilizer()
                    .set_gain_enabled(cmd == StabCmd::EnableGainStab)
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            StabCmd::EnableZeroStab | StabCmd::DisableZeroStab => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.stabilizer()
                    .set_zero_enabled(cmd == StabCmd::EnableZeroStab)
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            StabCmd::InitializeGainStab | StabCmd::InitializeZeroStab => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                if cmd == StabCmd::InitializeGainStab {
                    self.stabilizer().initialize_gain().await?;
                } else {
                    self.stabilizer().initialize_zero().await?;
                }
                Ok(AsciiResponse::ok(None))
            }
            StabCmd::ShowGainStab | StabCmd::ShowZeroStab => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let st = self.stabilizer().status().await?;
                let enabled = if cmd == StabCmd::ShowGainStab {
                    st.gain.enabled
                } else {
                    st.zero.enabled
                };
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            StabCmd::SetGainChannel | StabCmd::SetZeroChannel => {
                self.handle_set_stab_channel(line, cmd == StabCmd::SetGainChannel)
                    .await
            }
            StabCmd::SetGainWidth | StabCmd::SetZeroWidth => {
                self.handle_set_stab_width(line, cmd == StabCmd::SetGainWidth)
                    .await
            }
            StabCmd::ShowGainChannel
            | StabCmd::ShowZeroChannel
            | StabCmd::ShowGainWidth
            | StabCmd::ShowZeroWidth
            | StabCmd::SetZeroAdjustment
            | StabCmd::ShowZeroAdjustment
            | StabCmd::ListZeroAdjustment => self.dispatch_stab_queries(cmd, line).await,
        }
    }

    async fn dispatch_stab_queries(
        &self,
        cmd: StabCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            StabCmd::ShowGainChannel | StabCmd::ShowZeroChannel => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let (_, mid, _) = if cmd == StabCmd::ShowGainChannel {
                    self.stabilizer().gain_bounds().await?
                } else {
                    self.stabilizer().zero_bounds().await?
                };
                Ok(AsciiResponse::ok(Some(format_c(mid))))
            }
            StabCmd::ShowGainWidth | StabCmd::ShowZeroWidth => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let (min, _, max) = if cmd == StabCmd::ShowGainWidth {
                    self.stabilizer().gain_bounds().await?
                } else {
                    self.stabilizer().zero_bounds().await?
                };
                Ok(AsciiResponse::ok(Some(format_c(
                    max.saturating_sub(min).saturating_add(1),
                ))))
            }
            StabCmd::SetZeroAdjustment => {
                let val = match parse_1_i16(line) {
                    Ok(parsed) => parsed,
                    Err(resp) => return Ok(resp),
                };
                match self.amp().set_zero_offset(val).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            StabCmd::ShowZeroAdjustment => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let off = self.amp().zero_offset().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "ZERO_ADJ",
                    i32::from(off),
                ))))
            }
            StabCmd::ListZeroAdjustment => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "ZERO_ADJU -100 100 -16384 16383".to_owned(),
                )))
            }
            StabCmd::DisableGainStab
            | StabCmd::DisableZeroStab
            | StabCmd::EnableGainStab
            | StabCmd::EnableZeroStab
            | StabCmd::InitializeGainStab
            | StabCmd::InitializeZeroStab
            | StabCmd::SetGainChannel
            | StabCmd::SetGainWidth
            | StabCmd::SetZeroChannel
            | StabCmd::SetZeroWidth
            | StabCmd::ShowGainStab
            | StabCmd::ShowZeroStab => Ok(AsciiResponse::ok(None)),
        }
    }

    async fn handle_clear_roi(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let args = match validate_arities(line, &[0, 2]) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let (start, len) = if let [arg0, arg1] = args {
            let start = match parse_u16_arg(arg0) {
                Ok(val) => val,
                Err(resp) => return Ok(resp),
            };
            let len = match parse_u16_arg(arg1) {
                Ok(val) => val,
                Err(resp) => return Ok(resp),
            };
            (start, len)
        } else {
            let conv = self.amp().conversion_gain().await?;
            let inner = self.inner.lock().await;
            let wlen = inner.window_len.unwrap_or(conv);
            let clamped = wlen.min(conv.saturating_sub(inner.window_start));
            let wstart = inner.window_start;
            drop(inner);
            (wstart, clamped)
        };
        match self.rois().clear_range(start, len).await {
            Ok(()) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_set_data(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        // `SET_DATA val` (over window) or `SET_DATA start count val`
        // Preserves hardware ROI bit 31 via memory engine AND 0x8000_0000 then OR (val & 0x7FFF_FFFF).
        let args = match validate_arities(line, &[1, 3]) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let conv = self.amp().conversion_gain().await?;
        let (start, count, val) = match args {
            [arg0] => {
                let parsed = match parse_u32_arg(arg0) {
                    Ok(value) => value,
                    Err(resp) => return Ok(resp),
                };
                let inner = self.inner.lock().await;
                let wlen = inner.window_len.unwrap_or(conv);
                let wstart = inner.window_start;
                drop(inner);
                (wstart, wlen.min(conv.saturating_sub(wstart)), parsed)
            }
            [arg0, arg1, arg2] => {
                let start = match parse_u16_arg(arg0) {
                    Ok(value) => value,
                    Err(resp) => return Ok(resp),
                };
                let count = match parse_u16_arg(arg1) {
                    Ok(value) => value,
                    Err(resp) => return Ok(resp),
                };
                let value = match parse_u32_arg(arg2) {
                    Ok(value) => value,
                    Err(resp) => return Ok(resp),
                };
                (start, count, value)
            }
            _ => return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS)),
        };

        match self
            .acquisition()
            .fill_spectrum_counts(start, count, val)
            .await
        {
            Ok(()) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_set_stab_channel(
        &self,
        line: &ParsedLine,
        gain: bool,
    ) -> Result<AsciiResponse> {
        let center = match parse_1_u16(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let (en_bit, reg_min, reg_mid, reg_max) = if gain {
            (
                CTRL_GAIN_STAB_ENABLE,
                REG_GAIN_STAB_MIN,
                REG_GAIN_STAB_MID,
                REG_GAIN_STAB_MAX,
            )
        } else {
            (
                CTRL_ZERO_STAB_ENABLE,
                REG_ZERO_STAB_MIN,
                REG_ZERO_STAB_MID,
                REG_ZERO_STAB_MAX,
            )
        };
        let mut inner = self.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        if (ctrl & en_bit) != 0 {
            return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_STAB_ACTIVE));
        }
        let conv_raw = read_reg_u16(&mut inner.transport, REG_CONV_GAIN).await?;
        let conv_gain = conv_gain_reg_to_channels(conv_raw)?;
        let min_old = read_reg_u16(&mut inner.transport, reg_min).await?;
        let max_old = read_reg_u16(&mut inner.transport, reg_max).await?;
        let width = stabilizer_width_from_bounds(min_old, max_old).max(1);
        let (min, mid, max) = match stabilizer_window_to_bounds(center, width, conv_gain) {
            Ok(bounds) => bounds,
            Err(err) => return map_client_err(err),
        };
        write_reg_u16(
            &mut inner.transport,
            reg_max,
            max,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            reg_min,
            min,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            reg_mid,
            mid,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_stab_width(&self, line: &ParsedLine, gain: bool) -> Result<AsciiResponse> {
        let width = match parse_1_u16(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let (en_bit, reg_min, reg_mid, reg_max) = if gain {
            (
                CTRL_GAIN_STAB_ENABLE,
                REG_GAIN_STAB_MIN,
                REG_GAIN_STAB_MID,
                REG_GAIN_STAB_MAX,
            )
        } else {
            (
                CTRL_ZERO_STAB_ENABLE,
                REG_ZERO_STAB_MIN,
                REG_ZERO_STAB_MID,
                REG_ZERO_STAB_MAX,
            )
        };
        let mut inner = self.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        if (ctrl & en_bit) != 0 {
            return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_STAB_ACTIVE));
        }
        let conv_raw = read_reg_u16(&mut inner.transport, REG_CONV_GAIN).await?;
        let conv_gain = conv_gain_reg_to_channels(conv_raw)?;
        let center = read_reg_u16(&mut inner.transport, reg_mid).await?;
        let (min, mid, max) = match stabilizer_window_to_bounds(center, width, conv_gain) {
            Ok(bounds) => bounds,
            Err(err) => return map_client_err(err),
        };
        write_reg_u16(
            &mut inner.transport,
            reg_max,
            max,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            reg_min,
            min,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            reg_mid,
            mid,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_window(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let args = match validate_arities(line, &[0, 2]) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let [arg0, arg1] = args else {
            let mut inner = self.inner.lock().await;
            inner.window_start = 0;
            inner.window_len = None;
            drop(inner);
            return Ok(AsciiResponse::ok(None));
        };
        let start = match parse_u16_arg(arg0) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let len = match parse_u16_arg(arg1) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let conv = self.amp().conversion_gain().await?;
        if len == 0
            || start >= conv
            || u32::from(start).saturating_add(u32::from(len)) > u32::from(conv)
        {
            return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
        }
        let mut inner = self.inner.lock().await;
        inner.window_start = start;
        inner.window_len = Some(len);
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_show_spectrum_stat(
        &self,
        line: &ParsedLine,
        kind: SpectrumStatKind,
    ) -> Result<AsciiResponse> {
        let args = match validate_arities(line, &[0, 2]) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let conv = self.amp().conversion_gain().await?;
        let (start, len, roi_filter) = if let [arg0, arg1] = args {
            let start = match parse_u16_arg(arg0) {
                Ok(val) => val,
                Err(resp) => return Ok(resp),
            };
            let len = match parse_u16_arg(arg1) {
                Ok(val) => val,
                Err(resp) => return Ok(resp),
            };
            if start >= conv || u32::from(start).saturating_add(u32::from(len)) > u32::from(conv) {
                return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
            }
            (start, len, false)
        } else {
            (0_u16, conv, true)
        };
        let spec = self.acquisition().read_spectrum_range(start, len).await?;
        let any_roi = roi_filter && spec.roi_flags.iter().any(|&flag| flag);
        let (iter_start, iter_end) = if roi_filter && !any_roi {
            let inner = self.inner.lock().await;
            let wstart_u16 = inner.window_start.min(conv.saturating_sub(1));
            let wstart = usize::from(wstart_u16);
            let wlen = usize::from(
                inner
                    .window_len
                    .unwrap_or(conv)
                    .min(conv.saturating_sub(wstart_u16)),
            );
            drop(inner);
            (wstart, wstart.saturating_add(wlen).min(spec.counts.len()))
        } else {
            (0, spec.counts.len())
        };
        let mut sum: u32 = 0;
        let mut peak_val: u32 = 0;
        let mut peak_ch = start.saturating_add(u16::try_from(iter_start).unwrap_or(u16::MAX));
        for (idx, (&count, &is_roi)) in spec
            .counts
            .iter()
            .zip(&spec.roi_flags)
            .enumerate()
            .take(iter_end)
            .skip(iter_start)
        {
            if any_roi && !is_roi {
                continue;
            }
            sum = sum.saturating_add(count);
            if count > peak_val {
                peak_val = count;
                peak_ch = start.saturating_add(u16::try_from(idx).unwrap_or(u16::MAX));
            }
        }
        let data_str = match kind {
            SpectrumStatKind::Integral => format_g(sum),
            SpectrumStatKind::Peak => format_g(peak_val),
            SpectrumStatKind::PeakChannel => format_c(peak_ch),
        };
        Ok(AsciiResponse::ok(Some(data_str)))
    }

    async fn handle_show_window(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        if let Err(resp) = expect_0_args(line) {
            return Ok(resp);
        }
        let conv = self.amp().conversion_gain().await?;
        let (start, len) = {
            let mut inner = self.inner.lock().await;
            if inner.window_start >= conv {
                inner.window_start = 0;
                inner.window_len = None;
            }
            let wstart = inner.window_start;
            let wlen = match inner.window_len {
                Some(len_val) => {
                    let clamped = len_val.min(conv.saturating_sub(wstart));
                    inner.window_len = Some(clamped);
                    clamped
                }
                None => conv.saturating_sub(wstart),
            };
            drop(inner);
            (wstart, wlen)
        };
        Ok(AsciiResponse::ok(Some(format_d(start, len))))
    }
}
