use crate::ascii_common::{
    ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG, ParsedLine, WARN_MICRO_ROUNDED, format_c, format_f,
    format_float, format_long, parse_f64_arg, parse_u16_arg,
};
use crate::error::{DigiBaseError, Result};
use crate::ethernet::DigiBaseE;
use crate::ethernet::protocol::{
    CMD_SHOW_THRESHOLD_SAMPLE, dd_cmd1, query_flash_param, read_version_string, stage_flash_param,
};
use crate::ethernet::registers::{
    EthernetGateMode, EthernetInsightRoiSample, EthernetInsightTrigger,
};
use crate::transport::EthernetTransport;
use crate::types::{AsciiResponse, RetryPolicy};

use super::helpers::{
    expect_0_args, expect_0_or_1_args, expect_1_arg, expect_1_or_2_args, expect_2_args,
    f64_to_i32_saturating, map_client_err, parse_1_u8, parse_1_u16, parse_2_u16,
};
use super::table::{CMD_SET_THRESHOLD_SAMPLE, DioGateCmd, InsightCmd, TelemetryCmd};

impl<T: EthernetTransport> DigiBaseE<T> {
    pub(super) async fn dispatch_dio_gate(
        &self,
        cmd: DioGateCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            DioGateCmd::SetGate => {
                let id = match parse_1_u8(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                let mode = match EthernetGateMode::from_id(id) {
                    Ok(gate_mode) => gate_mode,
                    Err(err) => return map_client_err(err),
                };
                self.gate().set_mode(mode).await?;
                Ok(AsciiResponse::ok(None))
            }
            DioGateCmd::ShowGate => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mode = self.gate().mode().await?;
                Ok(AsciiResponse::ok(Some(format_f(mode.ascii_label()))))
            }
            DioGateCmd::ListGate => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "GATE None AcqCntrol AcqTrigger CoincGate EventCounter Routing Sync SyncMaster"
                        .to_owned(),
                )))
            }
            DioGateCmd::ShowInput => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                let val = self.dio().read_input().await?;
                Ok(AsciiResponse::ok(Some(format_c(val))))
            }
            DioGateCmd::SetOutput => {
                let (first, second) = match expect_1_or_2_args(line) {
                    Ok(pair) => pair,
                    Err(resp) => return Ok(resp),
                };
                let target = second.unwrap_or(first);
                let val = match parse_u16_arg(target) {
                    Ok(parsed) => parsed,
                    Err(resp) => return Ok(resp),
                };
                match self.dio().set_output(val).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            DioGateCmd::SetOutputHigh | DioGateCmd::SetOutputLow => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                self.dio()
                    .set_output(u16::from(cmd == DioGateCmd::SetOutputHigh))
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            DioGateCmd::ShowOutput => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                let val = self.dio().read_output().await?;
                Ok(AsciiResponse::ok(Some(format_c(val))))
            }
            DioGateCmd::StepOutput => {
                if let Err(resp) = expect_0_or_1_args(line) {
                    return Ok(resp);
                }
                let cur = self.dio().read_output().await?;
                self.dio().set_output(u16::from(cur == 0)).await?;
                Ok(AsciiResponse::ok(None))
            }
        }
    }

    pub(super) async fn dispatch_insight(
        &self,
        cmd: InsightCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            InsightCmd::SetTriggerSample => self.handle_set_trigger_sample(line).await,
            InsightCmd::ShowTriggerSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let trig = self.insight().trigger().await?;
                Ok(AsciiResponse::ok(Some(format_f(trig.ascii_label()))))
            }
            InsightCmd::ListTriggerSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "TRIG_SAMP Random LLD PeakDet Gate".to_owned(),
                )))
            }
            InsightCmd::SetRoiSample => self.handle_set_roi_sample(line).await,
            InsightCmd::ShowRoiSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let sample = self.insight().roi_sample().await?;
                Ok(AsciiResponse::ok(Some(format_c(sample.mask()))))
            }
            InsightCmd::ListRoiSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(
                    "ROI_SAMP <none> PileUpReject NegBLDisc BLR PosBLDisc Busy Gate PeakDet"
                        .to_owned(),
                )))
            }
            InsightCmd::ShowDelaySample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_c(0))))
            }
            InsightCmd::ShowLengthSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_c(1024))))
            }
            InsightCmd::ShowTimeSample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_float("TIME_SAMP", 0.04))))
            }
            InsightCmd::SetThresholdSample => self.handle_set_threshold_sample(line).await,
            InsightCmd::ShowThresholdSample => self.handle_show_threshold_sample(line).await,
            InsightCmd::Sample => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                match self.insight().read_waveform().await {
                    Ok(_) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
        }
    }

    pub(super) async fn dispatch_telemetry(
        &self,
        cmd: TelemetryCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            TelemetryCmd::ShowDetectorTemperature => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let temp = self.telemetry().detector_temperature_c().await?;
                Ok(AsciiResponse::ok(Some(format_float("DET_TEMP", temp))))
            }
            TelemetryCmd::ShowPcbTemperature => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let temp = self.telemetry().pcb_temperature_c().await?;
                Ok(AsciiResponse::ok(Some(format_f(&format!("{temp:.2}")))))
            }
            TelemetryCmd::ShowCrm => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let crm = self.telemetry().count_rate_monitor().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "CRM",
                    i32::from_be_bytes(crm.to_be_bytes()),
                ))))
            }
            TelemetryCmd::ShowMonitorMaximum => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_long("MAX", 0))))
            }
            TelemetryCmd::ShowMonitorLabel => match parse_1_u8(line) {
                Ok(0) => Ok(AsciiResponse::ok(Some(format_f("Event Counter")))),
                Ok(_) => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG)),
                Err(resp) => Ok(resp),
            },
            TelemetryCmd::ShowMonitorValue => match parse_1_u8(line) {
                Ok(0) => {
                    let cnt = self.telemetry().event_counter().await?;
                    Ok(AsciiResponse::ok(Some(format_f(&cnt.to_string()))))
                }
                Ok(1 | 2) => Ok(AsciiResponse::ok(Some(format_f("0")))),
                Ok(_) => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG)),
                Err(resp) => Ok(resp),
            },
            TelemetryCmd::ShowVersion => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mut inner = self.inner.lock().await;
                let ver = read_version_string(&mut inner.transport).await?;
                drop(inner);
                Ok(AsciiResponse::ok(Some(format_f(&ver))))
            }
            TelemetryCmd::ShowVersionLogic => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let ver = self.telemetry().fpga_version().await?;
                Ok(AsciiResponse::ok(Some(format_f(&format!(
                    "FPGA version={ver}"
                )))))
            }
            TelemetryCmd::ShowStatusLogic => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                Ok(AsciiResponse::ok(Some(format_c(1))))
            }
            TelemetryCmd::ShowSnum
            | TelemetryCmd::SetSnum
            | TelemetryCmd::SetDataApplication
            | TelemetryCmd::ShowDataApplication
            | TelemetryCmd::ShowRegister
            | TelemetryCmd::SetRegister
            | TelemetryCmd::Save
            | TelemetryCmd::Initialize => self.dispatch_telemetry_flash(cmd, line).await,
        }
    }

    async fn dispatch_telemetry_flash(
        &self,
        cmd: TelemetryCmd,
        line: &ParsedLine,
    ) -> Result<AsciiResponse> {
        match cmd {
            TelemetryCmd::ShowSnum => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                let mut inner = self.inner.lock().await;
                let sn = match query_flash_param(&mut inner.transport, "SerialNum").await {
                    Ok(val) => val,
                    Err(DigiBaseError::CommandRejected { .. }) => String::new(),
                    Err(err) => return Err(err),
                };
                drop(inner);
                Ok(AsciiResponse::ok(Some(format_f(&sn))))
            }
            TelemetryCmd::SetSnum => {
                let arg = match expect_1_arg(line) {
                    Ok(raw) => raw,
                    Err(resp) => return Ok(resp),
                };
                let mut inner = self.inner.lock().await;
                match stage_flash_param(&mut inner.transport, "SerialNum", &arg.text).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            TelemetryCmd::SetDataApplication => {
                let (key_arg, val_arg) = match expect_2_args(line) {
                    Ok(pair) => pair,
                    Err(resp) => return Ok(resp),
                };
                let mut inner = self.inner.lock().await;
                match stage_flash_param(&mut inner.transport, &key_arg.text, &val_arg.text).await {
                    Ok(()) => Ok(AsciiResponse::ok(None)),
                    Err(err) => map_client_err(err),
                }
            }
            TelemetryCmd::ShowDataApplication => {
                let key_arg = match expect_1_arg(line) {
                    Ok(raw) => raw,
                    Err(resp) => return Ok(resp),
                };
                let mut inner = self.inner.lock().await;
                match query_flash_param(&mut inner.transport, &key_arg.text).await {
                    Ok(val) => Ok(AsciiResponse::ok(Some(format_f(&val)))),
                    Err(err) => map_client_err(err),
                }
            }
            TelemetryCmd::ShowRegister => {
                let addr = match parse_1_u16(line) {
                    Ok(val) => val,
                    Err(resp) => return Ok(resp),
                };
                let val = self.registers().read_u16(addr).await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "REGISTER",
                    i32::from(val),
                ))))
            }
            TelemetryCmd::SetRegister => {
                let (addr, val) = match parse_2_u16(line) {
                    Ok(pair) => pair,
                    Err(resp) => return Ok(resp),
                };
                self.registers().write_u16(addr, val).await?;
                Ok(AsciiResponse::ok(None))
            }
            TelemetryCmd::Save => {
                if let Err(resp) = expect_0_args(line) {
                    return Ok(resp);
                }
                self.flash().save_params_to_flash().await?;
                Ok(AsciiResponse::ok(None))
            }
            TelemetryCmd::Initialize => self.handle_initialize(line).await,
            TelemetryCmd::ShowCrm
            | TelemetryCmd::ShowDetectorTemperature
            | TelemetryCmd::ShowMonitorLabel
            | TelemetryCmd::ShowMonitorMaximum
            | TelemetryCmd::ShowMonitorValue
            | TelemetryCmd::ShowPcbTemperature
            | TelemetryCmd::ShowStatusLogic
            | TelemetryCmd::ShowVersion
            | TelemetryCmd::ShowVersionLogic => Ok(AsciiResponse::ok(None)),
        }
    }

    async fn handle_initialize(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        if let Err(resp) = expect_0_args(line) {
            return Ok(resp);
        }
        self.flash().initialize_defaults().await?;
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_roi_sample(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let mask = match parse_1_u16(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let sample = match EthernetInsightRoiSample::from_mask(mask) {
            Ok(parsed) => parsed,
            Err(err) => return map_client_err(err),
        };
        self.insight().set_roi_sample(sample).await?;
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_set_threshold_sample(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        // Per §3.6 (`0x0052`): quantizes normalized `(-1..1)` or signed 24-bit
        // `(-8_388_608..=8_388_607)` and forwards via `DDCmd1(0x0052, val)`.
        let arg0 = match expect_1_arg(line) {
            Ok(raw) => raw,
            Err(resp) => return Ok(resp),
        };
        let val = match parse_f64_arg(arg0) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let has_frac_syntax = arg0
            .text
            .bytes()
            .any(|byte| matches!(byte, b'.' | b'e' | b'E'));
        let (quantized, rounded): (i32, bool) =
            if has_frac_syntax && (-1.0_f64..=1.0_f64).contains(&val) {
                let exact_scaled = val * 8_388_608.0_f64;
                let clamped = f64_to_i32_saturating(
                    exact_scaled
                        .round()
                        .clamp(-8_388_608.0_f64, 8_388_607.0_f64),
                );
                (
                    clamped,
                    (f64::from(clamped) - exact_scaled).abs() > 1e-3_f64,
                )
            } else if (-8_388_608.0_f64..=8_388_607.0_f64).contains(&val) {
                let rounded_i32 = f64_to_i32_saturating(val.round());
                (rounded_i32, (f64::from(rounded_i32) - val).abs() > 1e-6_f64)
            } else {
                return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
            };
        let mut inner = self.inner.lock().await;
        let (mac, mut mic) = dd_cmd1(
            &mut inner.transport,
            CMD_SET_THRESHOLD_SAMPLE,
            u32::from_be_bytes(quantized.to_be_bytes()),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        if mac == 0 && rounded {
            mic |= WARN_MICRO_ROUNDED;
        }
        Ok(AsciiResponse::with_status(None, mac, mic))
    }

    async fn handle_set_trigger_sample(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        let id = match parse_1_u16(line) {
            Ok(val) => val,
            Err(resp) => return Ok(resp),
        };
        let trig = match EthernetInsightTrigger::from_id(id) {
            Ok(parsed) => parsed,
            Err(err) => return map_client_err(err),
        };
        self.insight().set_trigger(trig).await?;
        Ok(AsciiResponse::ok(None))
    }

    async fn handle_show_threshold_sample(&self, line: &ParsedLine) -> Result<AsciiResponse> {
        // `0x0097` (`DDQuery2Int`): `[err_mac, err_mic, enable_be, val_be]` (10 wire bytes:
        // 2 status bytes + two 32-bit big-endian integers).
        if let Err(resp) = expect_0_args(line) {
            return Ok(resp);
        }
        let mut inner = self.inner.lock().await;
        let rx = inner
            .transport
            .mm_cmd(
                CMD_SHOW_THRESHOLD_SAMPLE,
                &[],
                10,
                RetryPolicy::Idempotent,
                None,
            )
            .await?;
        drop(inner);
        let [err_mac, err_mic, en0, en1, en2, en3, th0, th1, th2, th3, ..] = rx.as_slice() else {
            return Err(DigiBaseError::Protocol(format!(
                "ShowThresholdSample (0x0097) expected 10 bytes, got {}",
                rx.len()
            )));
        };
        if *err_mac != 0 {
            return Ok(AsciiResponse::with_status(None, *err_mac, *err_mic));
        }
        let enabled = u32::from_be_bytes([*en0, *en1, *en2, *en3]) != 0;
        let thresh = i32::from_be_bytes([*th0, *th1, *th2, *th3]);
        let label = if enabled { "THR_ENA" } else { "THR_DIS" };
        Ok(AsciiResponse::with_status(
            Some(format_long(label, thresh)),
            *err_mac,
            *err_mic,
        ))
    }
}
