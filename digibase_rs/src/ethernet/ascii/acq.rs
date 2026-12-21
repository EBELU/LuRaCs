use std::time::Duration;

use crate::ascii_common::{
    ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG, ParsedLine, format_c, format_f, format_g, format_m,
    parse_u16_arg, validate_arg_count, validate_arities,
};
use crate::error::Result;
use crate::ethernet::DigiBaseE;
use crate::ethernet::data;
use crate::ethernet::protocol::{read_reg_u16, read_show_status_raw, write_reg_u16};
use crate::ethernet::registers::{
    CTRL_0000_TEST_MODE, INSIGHT_TEST_MASK, INSIGHT_TEST_SHIFT, REG_CTRL_0000, REG_INSIGHT_CTRL,
    REG_LIVE_PRESET, REG_LIVE_TIME, REG_REAL_PRESET, REG_REAL_TIME, REG_TEST_MODE,
    ticks_10ms_to_ticks_20ms, ticks_20ms_to_ticks_10ms,
};
use crate::transport::EthernetTransport;
use crate::types::{AsciiResponse, EthernetAcquisitionMode, RetryPolicy};

use super::helpers::{
    expect_0_args, expect_0_or_1_args, map_client_err, parse_1_u8, parse_1_u32, parse_1_u64,
};
use super::table::{AcqCmd, ModeViewCmd, PresetCmd};

impl<T: EthernetTransport> DigiBaseE<T> {
    pub(super) async fn dispatch_acq(
        &self,
        cmd: AcqCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            AcqCmd::Start => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                self.acquisition().start().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqCmd::Stop => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                self.acquisition().stop().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqCmd::Clear => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.acquisition().clear().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqCmd::ClearCounters => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.acquisition().clear_counters().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqCmd::ClearData => self.handle_clear_data(line).await,
            AcqCmd::ClearAll => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.acquisition().clear_all().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqCmd::SetLive => self.handle_set_counter_time(line, true).await,
            AcqCmd::SetTrue => self.handle_set_counter_time(line, false).await,
            AcqCmd::ShowLive => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let raw = self.registers().read_u32(REG_LIVE_TIME).await?;
                Ok(AsciiResponse::ok(Some(format_g(ticks_10ms_to_ticks_20ms(
                    raw,
                )))))
            }
            AcqCmd::ShowTrue => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let raw = self.registers().read_u32(REG_REAL_TIME).await?;
                Ok(AsciiResponse::ok(Some(format_g(ticks_10ms_to_ticks_20ms(
                    raw,
                )))))
            }
            AcqCmd::ShowStatus => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mut inner = self.inner.lock().await;
                let raw = read_show_status_raw(&mut inner.transport).await?;
                drop(inner);
                let active = u16::from(raw.active());
                let hw_stat = if raw.hv_enabled() { 6 } else { 2 };
                Ok(AsciiResponse::ok(Some(format_m(
                    raw.live_time_ticks_20ms(),
                    raw.real_time_ticks_20ms(),
                    active,
                    hw_stat,
                ))))
            }
            AcqCmd::ShowActive => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let status = self.acquisition().status().await?;
                Ok(AsciiResponse::ok(Some(format_c(u16::from(
                    status.is_running(),
                )))))
            }
        }
    }

    pub(super) async fn dispatch_mode_view(
        &self,
        cmd: ModeViewCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            ModeViewCmd::SetModePha | ModeViewCmd::SetModeList | ModeViewCmd::SetModeSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mode = match cmd {
                    ModeViewCmd::SetModeList => EthernetAcquisitionMode::List,
                    ModeViewCmd::SetModeSample => EthernetAcquisitionMode::Sample,
                    ModeViewCmd::SetModePha
                    | ModeViewCmd::ListView
                    | ModeViewCmd::SetModeTest
                    | ModeViewCmd::SetView
                    | ModeViewCmd::ShowMode
                    | ModeViewCmd::ShowView => EthernetAcquisitionMode::Pha,
                };
                match self.acquisition().set_mode(mode).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            ModeViewCmd::SetModeTest => self.handle_set_mode_test(line).await,
            ModeViewCmd::ShowMode => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mode = self.acquisition().mode().await?;
                let label = match mode {
                    EthernetAcquisitionMode::Pha | EthernetAcquisitionMode::Test => "PHA",
                    EthernetAcquisitionMode::List => "LIS",
                    EthernetAcquisitionMode::Sample => "SAM",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
            ModeViewCmd::SetView => {
                let view = match parse_1_u8(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.acquisition().set_view(view).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            ModeViewCmd::ShowView => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let view = self.acquisition().view().await;
                Ok(AsciiResponse::ok(Some(format_g(u32::from(view)))))
            }
            ModeViewCmd::ListView => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some("VIEW Regular Routed".to_owned())))
            }
        }
    }

    pub(super) async fn dispatch_preset(
        &self,
        cmd: PresetCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            PresetCmd::ClearPresets => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.presets().clear_all().await?;
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::SetLivePreset | PresetCmd::SetTruePreset => {
                self.handle_set_preset_time(line, cmd == PresetCmd::SetLivePreset)
                    .await
            }
            PresetCmd::ShowLivePreset | PresetCmd::ShowTruePreset => {
                self.handle_show_preset_time(line, cmd == PresetCmd::ShowLivePreset)
                    .await
            }
            PresetCmd::ShowLiveRemaining | PresetCmd::ShowTrueRemaining => {
                self.handle_show_preset_remaining(line, cmd == PresetCmd::ShowLiveRemaining)
                    .await
            }
            PresetCmd::SetIntegralPreset => {
                let counts = match parse_1_u64(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.presets().set_roi_integral_preset(counts).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            PresetCmd::ShowIntegralPreset => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let preset = self.presets().roi_integral_preset().await?.unwrap_or(0);
                let val = u32::try_from(preset).unwrap_or(u32::MAX);
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            PresetCmd::SetPeakPreset => {
                let counts = match parse_1_u32(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                match self.presets().set_roi_peak_preset(counts).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            PresetCmd::ShowPeakPreset => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let preset = self.presets().roi_peak_preset().await?.unwrap_or(0);
                Ok(AsciiResponse::ok(Some(format_g(preset))))
            }
        }
    }

    async fn handle_clear_data(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let args = match validate_arities(line, &[0, 2]) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let [arg0, arg1] = args else {
            self.acquisition().clear_data().await?;
            return Ok(AsciiResponse::ok(None));
        };
        let start = match parse_u16_arg(arg0) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let count = match parse_u16_arg(arg1) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        match self.acquisition().clear_data_range(start, count).await {
            Ok(()) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_set_counter_time(
        &self,
        line: &ParsedLine,
        is_live: bool,
    ) -> Result<AsciiResponse> {
        let ticks_20ms = match parse_1_u32(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let ticks_10ms = match ticks_20ms_to_ticks_10ms(ticks_20ms) {
            Ok(val) => val,
            Err(err) => return map_client_err(err),
        };
        let dur = Duration::from_millis(u64::from(ticks_10ms).saturating_mul(10));
        let res = if is_live {
            self.acquisition().set_live_time(dur).await
        } else {
            self.acquisition().set_real_time(dur).await
        };
        match res {
            Ok(_) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_set_mode_test(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let args = match validate_arg_count(line, 0, 1) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let Some(arg0) = args.first() else {
            return match self
                .acquisition()
                .set_mode(EthernetAcquisitionMode::Test)
                .await
            {
                Ok(()) => Ok(AsciiResponse::ok(None)),
                Err(err) => map_client_err(err),
            };
        };
        let mode_code = match parse_u16_arg(arg0) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let mut inner = self.inner.lock().await;
        if (100..=103).contains(&mode_code) {
            let cur = read_reg_u16(&mut inner.transport, REG_INSIGHT_CTRL).await?;
            let bits = ((mode_code & 3) << INSIGHT_TEST_SHIFT) & INSIGHT_TEST_MASK;
            write_reg_u16(
                &mut inner.transport,
                REG_INSIGHT_CTRL,
                (cur & !INSIGHT_TEST_MASK) | bits,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            data::arm_insight(&mut inner.transport).await?;
        } else if (200..=201).contains(&mode_code) {
            let cur = read_reg_u16(&mut inner.transport, REG_CTRL_0000).await?;
            let updated = if (mode_code & 1) != 0 {
                cur | CTRL_0000_TEST_MODE
            } else {
                cur & !CTRL_0000_TEST_MODE
            };
            write_reg_u16(
                &mut inner.transport,
                REG_CTRL_0000,
                updated,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            data::arm_insight(&mut inner.transport).await?;
        } else {
            let val = if mode_code == 0 {
                0_u16
            } else if mode_code < 16 {
                1_u16 << mode_code
            } else {
                return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
            };
            write_reg_u16(
                &mut inner.transport,
                REG_TEST_MODE,
                val,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            inner.test_mode_active = val != 0;
        }
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_preset_time(&self, line: &ParsedLine, live: bool) -> Result<AsciiResponse> {
        let ticks_20ms = match parse_1_u32(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        if ticks_20ms_to_ticks_10ms(ticks_20ms).is_err() {
            return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
        }
        let dur = Duration::from_millis(u64::from(ticks_20ms).saturating_mul(20));
        let res = if live {
            self.presets().set_live_time(dur).await
        } else {
            self.presets().set_real_time(dur).await
        };
        match res {
            Ok(_) => Ok(AsciiResponse::ok(None)),
            Err(err) => map_client_err(err),
        }
    }

    async fn handle_show_preset_remaining(
        &self,
        line: &ParsedLine,
        live: bool,
    ) -> Result<AsciiResponse> {
        if let Err(resp) = expect_0_args(line) {
            return Ok(resp);
        }
        let (preset_reg, time_reg) = if live {
            (REG_LIVE_PRESET, REG_LIVE_TIME)
        } else {
            (REG_REAL_PRESET, REG_REAL_TIME)
        };
        let preset = self.registers().read_u32(preset_reg).await?;
        let elapsed = self.registers().read_u32(time_reg).await?;
        Ok(AsciiResponse::ok(Some(format_g(ticks_10ms_to_ticks_20ms(
            preset.saturating_sub(elapsed),
        )))))
    }

    async fn handle_show_preset_time(
        &self,
        line: &ParsedLine,
        live: bool,
    ) -> Result<AsciiResponse> {
        if let Err(resp) = expect_0_args(line) {
            return Ok(resp);
        }
        let reg = if live {
            REG_LIVE_PRESET
        } else {
            REG_REAL_PRESET
        };
        let raw = self.registers().read_u32(reg).await?;
        Ok(AsciiResponse::ok(Some(format_g(ticks_10ms_to_ticks_20ms(
            raw,
        )))))
    }
}
