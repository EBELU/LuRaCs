use crate::ascii_common::{
    ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG, ParsedLine, format_bool, format_c, format_d, format_f,
    format_float, format_long, ok_maybe_rounded, parse_f64_arg,
};
use crate::error::Result;
use crate::ethernet::DigiBaseE;
use crate::ethernet::registers::{
    FINE_GAIN_MAX, FINE_GAIN_MIN, FINE_GAIN_SCALE, REG_SHAPING_RISE_PLUS_FLAT,
    REG_SHAPING_RISETIME, fine_gain_to_raw, shaping_ticks_to_us,
};
use crate::transport::EthernetTransport;
use crate::types::AsciiResponse;

use super::helpers::{
    expect_0_args, expect_1_arg, f64_to_u16_saturating, map_client_err, parse_1_f64,
    parse_1_or_2_f64_i32, parse_1_u16,
};
use super::table::{AmpCmd, HvCmd, ShapingCmd};

impl<T: EthernetTransport> DigiBaseE<T> {
    pub(super) async fn dispatch_amp(
        &self,
        cmd: AmpCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            AmpCmd::SetGainConversion => self.handle_set_gain_conversion(line).await,
            AmpCmd::ShowGainConversion => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let channels = self.amp().conversion_gain().await?;
                Ok(AsciiResponse::ok(Some(format_c(channels))))
            }
            AmpCmd::ListGainConversion => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "GAIN_CONV 256 512 1024 2048".to_owned(),
                )))
            }
            AmpCmd::SetGainFine => self.handle_set_gain_fine(line).await,
            AmpCmd::ShowGainFine => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let gain = self.amp().fine_gain().await?;
                Ok(AsciiResponse::ok(Some(format_float("GAIN_FINE", gain))))
            }
            AmpCmd::VerifyGainFine => Self::handle_verify_gain_fine(line),
            AmpCmd::ShowGainAdjustment => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let pct = self.amp().gain_adjustment_percent().await?;
                Ok(AsciiResponse::ok(Some(format_long("GAIN_ADJ", pct))))
            }
            AmpCmd::SetGainAdjustment => self.handle_set_gain_adjustment(line).await,
            AmpCmd::ListGainFine => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "GAIN_FINE 0.33 1.00 1443392 4330176".to_owned(),
                )))
            }
            AmpCmd::ListGainAdjustment => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "GAIN_ADJU -100 100 -100 100".to_owned(),
                )))
            }
            AmpCmd::ShowGainPolarity => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_f("POS"))))
            }
            AmpCmd::SetLld | AmpCmd::SetUld | AmpCmd::ShowLld | AmpCmd::ShowUld => {
                self.handle_amp_discriminator(cmd, line).await
            }
        }
    }

    pub(super) async fn dispatch_hv(&self, cmd: HvCmd, line: &ParsedLine) -> Result<AsciiResponse> {
        match cmd {
            HvCmd::SetHv => {
                let volts = match parse_1_f64(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.hv().set_target(volts).await {
                    Ok(_) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            HvCmd::EnableHv | HvCmd::DisableHv => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                match self.hv().set_enabled(cmd == HvCmd::EnableHv).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            HvCmd::ShowHv | HvCmd::ShowHvActual | HvCmd::ShowHvTarget => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let hv = self.hv().status().await?;
                let raw_volts = match cmd {
                    HvCmd::ShowHv if hv.enabled => hv.actual_volts,
                    HvCmd::ShowHvActual => hv.actual_volts,
                    HvCmd::ShowHv | HvCmd::ShowHvTarget => hv.target_volts,
                    HvCmd::DisableHv
                    | HvCmd::EnableHv
                    | HvCmd::ListHv
                    | HvCmd::SetHv
                    | HvCmd::ShowHvPolarity => 0.0_f64,
                };
                let volts = f64_to_u16_saturating((raw_volts + 0.5_f64).floor());
                let stat = if hv.enabled { 6 } else { 2 };
                Ok(AsciiResponse::ok(Some(format_d(volts, stat))))
            }
            HvCmd::ShowHvPolarity => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_f("POS"))))
            }
            HvCmd::ListHv => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some("HV 0 1200 0 960".to_owned())))
            }
        }
    }

    pub(super) async fn dispatch_shaping(
        &self,
        cmd: ShapingCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            ShapingCmd::SetShapingRisetime => {
                let us = match parse_1_f64(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.shaping().set_rise_time_us(us).await {
                    Ok(outcome) => Ok(ok_maybe_rounded(outcome.is_rounded())),
                    Err(err) => map_client_err(err),
                }
            }
            ShapingCmd::ShowShapingRisetime => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let us = self.shaping().rise_time_us().await?;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_RISE", us))))
            }
            ShapingCmd::VerifyShapingRisetime | ShapingCmd::VerifyShapingFlattop => {
                self.handle_verify_shaping(line, cmd == ShapingCmd::VerifyShapingRisetime)
            }
            ShapingCmd::ListShapingRisetime => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "SHAP_RISE 0.60 2.00 15 50".to_owned(),
                )))
            }
            ShapingCmd::SetShapingFlattop => {
                let us = match parse_1_f64(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.shaping().set_flat_top_us(us).await {
                    Ok(outcome) => Ok(ok_maybe_rounded(outcome.is_rounded())),
                    Err(err) => map_client_err(err),
                }
            }
            ShapingCmd::ShowShapingFlattop => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let us = self.shaping().flat_top_us().await?;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_FLAT", us))))
            }
            ShapingCmd::ListShapingFlattop => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "SHAP_FLAT 0.04 2.00 1 50".to_owned(),
                )))
            }
            ShapingCmd::SetShaping => {
                // Per §3.6: SET_SHAPING is rejected with 0x83/0x81 (%131129086) on digiBASE-E.
                if let Err(resp) = expect_1_arg(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
            }
            ShapingCmd::ShowShaping => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let tdsiz = self
                    .registers()
                    .read_u16(REG_SHAPING_RISE_PLUS_FLAT)
                    .await?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "SHAP",
                    shaping_ticks_to_us(tdsiz),
                ))))
            }
            ShapingCmd::ListShaping => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "SHAPING 120 125 150 175 200 250 300 350 450 500 600 700 800 900 1000"
                        .to_owned(),
                )))
            }
            ShapingCmd::ShowInspWidth
            | ShapingCmd::EnablePur
            | ShapingCmd::DisablePur
            | ShapingCmd::ShowPur
            | ShapingCmd::SetCorrectionAll
            | ShapingCmd::SetCorrectionFlattop
            | ShapingCmd::ShowCorrectionFlattop => self.dispatch_shaping_aux(cmd, line).await,
        }
    }

    async fn dispatch_shaping_aux(
        &self,
        cmd: ShapingCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            ShapingCmd::ShowInspWidth => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let trsiz = self.registers().read_u16(REG_SHAPING_RISETIME).await?;
                let tdsiz = self
                    .registers()
                    .read_u16(REG_SHAPING_RISE_PLUS_FLAT)
                    .await?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "INSP_WIDTH",
                    shaping_ticks_to_us(trsiz.saturating_add(tdsiz)),
                ))))
            }
            ShapingCmd::EnablePur | ShapingCmd::DisablePur => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.shaping()
                    .set_pur_enabled(cmd == ShapingCmd::EnablePur)
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            ShapingCmd::ShowPur => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let enabled = self.shaping().pur_enabled().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            ShapingCmd::SetCorrectionAll | ShapingCmd::SetCorrectionFlattop => {
                let raw = match expect_1_arg(line) {
                    Ok(arg) => arg,
                    Err(resp) => return Ok(resp),
                };
                let val = match parse_f64_arg(raw) {
                    Ok(parsed) if (-1.0_f64..=0.992_187_5_f64).contains(&parsed) => parsed,
                    Ok(_) | Err(_) => {
                        return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                    }
                };
                let stepped = (val * 128.0_f64).round() / 128.0_f64;
                let rounded = (stepped - val).abs() > 1e-6_f64;
                Ok(ok_maybe_rounded(rounded))
            }
            ShapingCmd::ShowCorrectionFlattop => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_float("CORR_FLAT", 0.0))))
            }
            ShapingCmd::ListShaping
            | ShapingCmd::ListShapingFlattop
            | ShapingCmd::ListShapingRisetime
            | ShapingCmd::SetShaping
            | ShapingCmd::SetShapingFlattop
            | ShapingCmd::SetShapingRisetime
            | ShapingCmd::ShowShaping
            | ShapingCmd::ShowShapingFlattop
            | ShapingCmd::ShowShapingRisetime
            | ShapingCmd::VerifyShapingFlattop
            | ShapingCmd::VerifyShapingRisetime => Ok(AsciiResponse::ok(None)),
        }
    }

    async fn handle_amp_discriminator(
        &self,
        cmd: AmpCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            AmpCmd::SetLld | AmpCmd::SetUld => {
                let channel = match parse_1_u16(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                let res = if cmd == AmpCmd::SetLld {
                    self.amp().set_lld(channel).await
                } else {
                    self.amp().set_uld(channel).await
                };
                match res {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            AmpCmd::ShowLld | AmpCmd::ShowUld => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let channel = if cmd == AmpCmd::ShowLld {
                    self.amp().lld().await?
                } else {
                    self.amp().uld().await?
                };
                Ok(AsciiResponse::ok(Some(format_c(channel))))
            }
            AmpCmd::ListGainAdjustment
            | AmpCmd::ListGainConversion
            | AmpCmd::ListGainFine
            | AmpCmd::SetGainAdjustment
            | AmpCmd::SetGainConversion
            | AmpCmd::SetGainFine
            | AmpCmd::ShowGainAdjustment
            | AmpCmd::ShowGainConversion
            | AmpCmd::ShowGainFine
            | AmpCmd::ShowGainPolarity
            | AmpCmd::VerifyGainFine => Ok(AsciiResponse::ok(None)),
        }
    }

    async fn handle_set_gain_adjustment(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let pct = match parse_1_f64(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        match self.amp().set_gain_adjustment_percent(pct).await {
            Ok(()) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_set_gain_conversion(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let channels = match parse_1_u16(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        self.amp().set_conversion_gain(channels).await?;
        let mut inner = self.inner.lock().await;
        if inner.window_start >= channels {
            inner.window_start = 0;
            inner.window_len = None;
        } else if let Some(wlen) = inner.window_len {
            inner.window_len = Some(wlen.min(channels.saturating_sub(inner.window_start)));
        }
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_gain_fine(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let gain = match parse_1_f64(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        match self.amp().set_fine_gain(gain).await {
            Ok(outcome) => Ok(ok_maybe_rounded(outcome.is_rounded())),
            Err(err) => map_client_err(err),
        }
    }

    fn handle_verify_gain_fine(line: &ParsedLine) -> Result<AsciiResponse> {
        let (val, delta) = match parse_1_or_2_f64_i32(line) {
            Ok(pair) => pair,
            Err(resp) => return Ok(resp),
        };
        let stepped = f64::mul_add(f64::from(delta), FINE_GAIN_SCALE, val)
            .clamp(FINE_GAIN_MIN, FINE_GAIN_MAX);
        let (_, outcome) = match fine_gain_to_raw(stepped) {
            Ok(pair) => pair,
            Err(err) => return map_client_err(err),
        };
        Ok(AsciiResponse::ok(Some(format_float(
            "GAIN_FINE",
            outcome.applied,
        ))))
    }

    fn handle_verify_shaping(&self, line: &ParsedLine, risetime: bool) -> Result<AsciiResponse> {
        let (us, delta) = match parse_1_or_2_f64_i32(line) {
            Ok(pair) => pair,
            Err(resp) => return Ok(resp),
        };
        let res = if risetime {
            self.shaping().verify_rise_time_us(us, delta)
        } else {
            self.shaping().verify_flat_top_us(us, delta)
        };
        let label = if risetime { "SHAP_RISE" } else { "SHAP_FLAT" };
        match res {
            Ok(val) => Ok(AsciiResponse::ok(Some(format_float(label, val)))),
            Err(err) => map_client_err(err),
        }
    }
}
