//! CONNECTIONS-32 ASCII command adapter (`DigiBaseUsb::send_ascii`) for USB `digiBASE`
//! and `digiBASE-RH`.
//!
//! Protocol-level rejections (unrecognized command `%129001082`, invalid argument/range
//! `%131129086`, wrong argument count `%131133081`, device busy `%131135083`, stabilizer
//! active `%131136084`) return `Ok(AsciiResponse)` with `macro_code != 0`. Non-fatal
//! hardware quantization warnings return `Ok(AsciiResponse)` with `macro_code == 0` and
//! `micro_code == 64` (`%000064079`). Transport, I/O, and [`DigiBaseError::FpgaNotConfigured`]
//! failures propagate as `Err(DigiBaseError)`.

use std::time::Duration;

use crate::ascii_common::{
    CmdSpec, ERR_MACRO_EXEC, ERR_MACRO_SYNTAX, ERR_MICRO_BUSY, ERR_MICRO_INVALID_ARG,
    ERR_MICRO_STAB_ACTIVE, ERR_MICRO_UNRECOGNIZED, ParsedLine, RawArg, format_a, format_bool,
    format_c, format_d, format_f, format_float, format_g, format_j, format_long, format_m,
    format_ulong2, format_ulong4, match_command, ok_maybe_rounded, parse_f64_arg, parse_i16_arg,
    parse_i32_arg, parse_line, parse_u8_arg, parse_u16_arg, parse_u32_arg, scan_next_roi,
    validate_arg_count, validate_arities,
};
use crate::error::{DigiBaseError, Result};
use crate::transport::{DigiBaseUsbVariant, UsbTransport};
use crate::types::{AcquisitionMode, AsciiResponse};
use crate::usb::DigiBaseUsb;
use crate::usb::data::USB_PHA_CHANNELS;
use crate::usb::fpga;
use crate::usb::state::{
    CTRL_GAIN_STAB_EN, CTRL_HV_EN, CTRL_ZERO_STAB_EN, CTRL2_FAKE_DATA, CTRL2_INIT_STROBE,
    FINE_GAIN_MAX, FINE_GAIN_MIN, FINE_GAIN_STEP, INSIGHT_ROI_MASK, INSIGHT_TRIG_MASK,
    INSIGHT_TRIG_SHIFT, INSIGHT_WFM_SOURCE, MAX_CHANNEL, STATUS_RUNNING, TIME_TICK_MS,
    WIDTH_FLATTOP_MASK, WIDTH_RISE_MASK, fine_gain_to_raw, shaping_ordinal_to_raw,
    shaping_raw_to_ordinal,
};

/// `SHOW_FEATURES` 128-bit mask when `AllowPUR == false`.
pub const USB_FEATURES_NO_PUR: [u32; 4] = [0x8020_193D, 0x6089_800C, 0x81A8_0100, 0x0000_0028];

/// `SHOW_FEATURES` 128-bit mask when `AllowPUR == true`.
pub const USB_FEATURES_ALLOW_PUR: [u32; 4] = [0x8020_193D, 0x6189_800C, 0x81A8_0100, 0x0000_0028];

#[rustfmt::skip]
const USB_CMD_TABLE: &[CmdSpec<UsbAsciiCmd>] = &[
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Clear),                         parts: &["CLEAR"],                               min_lens: &[2]       },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearAll),                      parts: &["CLEAR", "ALL"],                        min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearCounters),                 parts: &["CLEAR", "COUNTERS"],                   min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearCounters),                 parts: &["CLEAR", "COUNTER"],                    min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearData),                     parts: &["CLEAR", "DATA"],                       min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearPresets),                  parts: &["CLEAR", "PRESETS"],                    min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::ClearPresets),                  parts: &["CLEAR", "PRESET"],                     min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::ClearRoi),                      parts: &["CLEAR", "ROI"],                        min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::DisableGainStab),     parts: &["DISABLE", "GAIN", "STABILIZATION"],    min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::DisableHv),                       parts: &["DISABLE", "HV"],                       min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::DisableZeroStab),     parts: &["DISABLE", "ZERO", "STABILIZATION"],    min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::EnableGainStab),      parts: &["ENABLE", "GAIN", "STABILIZATION"],     min_lens: &[1, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::EnableHv),                        parts: &["ENABLE", "HV"],                        min_lens: &[1, 2]    },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::EnableZeroStab),      parts: &["ENABLE", "ZERO", "STABILIZATION"],     min_lens: &[1, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Initialize),                    parts: &["INITIALIZE"],                          min_lens: &[1]       },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::InitializeGainStab),  parts: &["INITIALIZE", "GAIN", "STABILIZATION"], min_lens: &[1, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::InitializeZeroStab),  parts: &["INITIALIZE", "ZERO", "STABILIZATION"], min_lens: &[1, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Reset),                         parts: &["RESET"],                               min_lens: &[3]       },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Sample),                        parts: &["SAMPLE"],                              min_lens: &[3]       },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::SetGainChannel),      parts: &["SET", "GAIN", "CHANNEL"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::SetGainConversion),           parts: &["SET", "GAIN", "CONVERSION"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::SetGainFine),                 parts: &["SET", "GAIN", "FINE"],                 min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::SetGainWidth),        parts: &["SET", "GAIN", "WIDTH"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::SetHv),                           parts: &["SET", "HV"],                           min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::SetLivePreset),             parts: &["SET", "LIVE", "PRESET"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::SetLld),                      parts: &["SET", "LLDISCRIMINATOR"],              min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Mode(ModeCmd::SetModePha),                  parts: &["SET", "MODE", "PHA"],                  min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Mode(ModeCmd::SetModeList),                 parts: &["SET", "MODE", "LIST"],                 min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Mode(ModeCmd::SetModeSample),               parts: &["SET", "MODE", "SAMPLE"],               min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Mode(ModeCmd::SetModeTest),                 parts: &["SET", "MODE", "TEST"],                 min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::SetRoi),                        parts: &["SET", "ROI"],                          min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::SetRoiSample),                    parts: &["SET", "ROI", "SAMPLE"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::SetShapingFlattop),     parts: &["SET", "SHAPING", "FLATTOP"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::SetShapingRisetime),    parts: &["SET", "SHAPING", "RISETIME"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::SetShaping),            parts: &["SET", "SHAPING"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::SetTriggerSample),                parts: &["SET", "TRIGGER", "SAMPLE"],            min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::SetDelaySample),                  parts: &["SET", "DELAY", "SAMPLE"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::SetTruePreset),             parts: &["SET", "TRUE", "PRESET"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::SetUld),                      parts: &["SET", "ULDISCRIMINATOR"],              min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::SetZeroAdjustment),           parts: &["SET", "ZERO", "ADJUSTMENT"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::SetZeroChannel),      parts: &["SET", "ZERO", "CHANNEL"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::SetZeroWidth),        parts: &["SET", "ZERO", "WIDTH"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::SetGate),                         parts: &["SET", "GATE"],                         min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::SetAuxIo),                        parts: &["SET", "AUX", "IO"],                    min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::SetPur),                        parts: &["SET", "PUR"],                          min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::EnablePur),                     parts: &["ENABLE", "PUR"],                       min_lens: &[1, 3]    },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::DisablePur),                    parts: &["DISABLE", "PUR"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::SetInspWidth),                  parts: &["SET", "INSP", "WIDTH"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::SetProtWidth),                  parts: &["SET", "PROT", "WIDTH"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::SetWindow),                     parts: &["SET", "WINDOW"],                       min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowActive),                parts: &["SHOW", "ACTIVE"],                      min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowActive),                parts: &["SHOW", "ACTIVE", "DEVICES"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Configuration),       parts: &["SHOW", "CONFIGURATION"],               min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::ConfigurationMask),   parts: &["SHOW", "CONFIGURATION", "MASK"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SHOW", "DEBUG"],                       min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowDelaySample),                 parts: &["SHOW", "DELAY", "SAMPLE"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::ShowGainAdjustment),          parts: &["SHOW", "GAIN", "ADJUSTMENT"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::ShowGainChannel),     parts: &["SHOW", "GAIN", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::ShowGainConversion),          parts: &["SHOW", "GAIN", "CONVERSION"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::ShowGainFine),                parts: &["SHOW", "GAIN", "FINE"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::ShowGainPolarity),            parts: &["SHOW", "GAIN", "POLARITY"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::ShowGainStab),        parts: &["SHOW", "GAIN", "STABILIZATION"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::GainStab(GainStabCmd::ShowGainWidth),       parts: &["SHOW", "GAIN", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::ShowHv),                          parts: &["SHOW", "HV"],                          min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::ShowHvActual),                    parts: &["SHOW", "HV", "ACTUAL"],                min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::ShowHvTarget),                    parts: &["SHOW", "HV", "TARGET"],                min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Hv(HvCmd::ShowHvPolarity),                  parts: &["SHOW", "HV", "POLARITY"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::Integral),                  parts: &["SHOW", "INTEGRAL"],                    min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowLengthSample),                parts: &["SHOW", "LENGTH", "SAMPLE"],            min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowLive),                  parts: &["SHOW", "LIVE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowLivePreset),            parts: &["SHOW", "LIVE", "PRESET"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowLiveRemaining),         parts: &["SHOW", "LIVE", "REMAINING"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::ShowLld),                     parts: &["SHOW", "LLDISCRIMINATOR"],             min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Mode(ModeCmd::ShowMode),                    parts: &["SHOW", "MODE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SHOW", "MODE", "TEST"],                min_lens: &[2, 2, 2] },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::ShowNext),                      parts: &["SHOW", "NEXT"],                        min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::Peak),                      parts: &["SHOW", "PEAK"],                        min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::PeakChannel),               parts: &["SHOW", "PEAK", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::ShowRoi),                       parts: &["SHOW", "ROI"],                         min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowRoiSample),                   parts: &["SHOW", "ROI", "SAMPLE"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::ShowShapingFlattop),    parts: &["SHOW", "SHAPING", "FLATTOP"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::ShowShapingRisetime),   parts: &["SHOW", "SHAPING", "RISETIME"],         min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::ShowShaping),           parts: &["SHOW", "SHAPING"],                     min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Snum),                parts: &["SHOW", "SNUM"],                        min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowStatus),                parts: &["SHOW", "STATUS"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowTrue),                  parts: &["SHOW", "TRUE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowTruePreset),            parts: &["SHOW", "TRUE", "PRESET"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Timer(TimerCmd::ShowTrueRemaining),         parts: &["SHOW", "TRUE", "REMAINING"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::ShowUld),                     parts: &["SHOW", "ULDISCRIMINATOR"],             min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Version),             parts: &["SHOW", "VERSION"],                     min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Disc(DiscCmd::ShowZeroAdjustment),          parts: &["SHOW", "ZERO", "ADJUSTMENT"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::ShowZeroChannel),     parts: &["SHOW", "ZERO", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::ShowZeroStab),        parts: &["SHOW", "ZERO", "STABILIZATION"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::ZeroStab(ZeroStabCmd::ShowZeroWidth),       parts: &["SHOW", "ZERO", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowTriggerSample),               parts: &["SHOW", "TRIGGER", "SAMPLE"],           min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowTimeSample),                  parts: &["SHOW", "TIME", "SAMPLE"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::MonitorMaximum),            parts: &["SHOW", "MONITOR", "MAXIMUM"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::MonitorLabel),              parts: &["SHOW", "MONITOR", "LABEL"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Stats(StatsCmd::MonitorValue),              parts: &["SHOW", "MONITOR", "VALUE"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowGate),                        parts: &["SHOW", "GATE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: UsbAsciiCmd::Io(IoCmd::ShowAuxIo),                       parts: &["SHOW", "AUX", "IO"],                   min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Nai),                 parts: &["SHOW", "NAI"],                         min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::ShowPur),                       parts: &["SHOW", "PUR"],                         min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::ShowInspWidth),                 parts: &["SHOW", "INSP", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Pur(PurCmd::ShowProtWidth),                 parts: &["SHOW", "PROT", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::StatusLogic),         parts: &["SHOW", "STATUS", "LOGIC"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Device),              parts: &["SHOW", "DEVICE"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Segment),             parts: &["SHOW", "SEGMENT"],                     min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Features),            parts: &["SHOW", "FEATURES"],                    min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Radix),               parts: &["SHOW", "RADIX"],                       min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Identity(IdentityCmd::Remote),              parts: &["SHOW", "REMOTE"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Roi(RoiCmd::ShowWindow),                    parts: &["SHOW", "WINDOW"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Start),                         parts: &["START"],                               min_lens: &[2]       },
    CmdSpec { id: UsbAsciiCmd::Acq(AcqCmd::Stop),                          parts: &["STOP"],                                min_lens: &[3]       },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::Gate),                        parts: &["LIST", "GATE"],                        min_lens: &[3, 2]    },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::GainAdjustment),              parts: &["LIST", "GAIN", "ADJUSTMENT"],          min_lens: &[3, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::ZeroAdjustment),              parts: &["LIST", "ZERO", "ADJUSTMENT"],          min_lens: &[3, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::Shaping),                     parts: &["LIST", "SHAPING"],                     min_lens: &[3, 3]    },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::GainConversion),              parts: &["LIST", "GAIN", "CONVERSION"],          min_lens: &[3, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::GainFine),                    parts: &["LIST", "GAIN", "FINE"],                min_lens: &[3, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::Hv),                          parts: &["LIST", "HV"],                          min_lens: &[3, 2]    },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::RoiSample),                   parts: &["LIST", "ROI", "SAMPLE"],               min_lens: &[3, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::ShapingRisetime),             parts: &["LIST", "SHAPING", "RISETIME"],         min_lens: &[3, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::List(ListCmd::TriggerSample),               parts: &["LIST", "TRIGGER", "SAMPLE"],           min_lens: &[3, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Gain(GainCmd::VerifyGainFine),              parts: &["VERIFY", "GAIN", "FINE"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: UsbAsciiCmd::Shaping(ShapingCmd::VerifyShapingRisetime), parts: &["VERIFY", "SHAPING", "RISETIME"],       min_lens: &[2, 3, 3] },

    // Benign no-ops from §2.5
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["COMPUTER"],                            min_lens: &[2]       },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["DISABLE", "REMOTE"],                   min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["ENABLE", "REMOTE"],                    min_lens: &[1, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["DISABLE", "TRIGGER", "SPECTRUM"],      min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["ENABLE", "TRIGGER", "SPECTRUM"],       min_lens: &[1, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["RESET", "REMOTE"],                     min_lens: &[3, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SET", "DEVICE"],                       min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SET", "DISPLAY"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SET", "RADIX", "BINARY"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SET", "SEGMENT"],                      min_lens: &[2, 3]    },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["SET", "SHAPING", "CUSP"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: UsbAsciiCmd::NoOp,                                       parts: &["TERMINAL"],                            min_lens: &[3]       },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcqCmd {
    Clear,
    ClearAll,
    ClearCounters,
    ClearData,
    ClearPresets,
    Initialize,
    Reset,
    Sample,
    Start,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscCmd {
    SetLld,
    SetUld,
    SetZeroAdjustment,
    ShowLld,
    ShowUld,
    ShowZeroAdjustment,
}

enum DispatchExit {
    Client(DigiBaseError),
    Protocol(AsciiResponse),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GainCmd {
    SetGainConversion,
    SetGainFine,
    ShowGainAdjustment,
    ShowGainConversion,
    ShowGainFine,
    ShowGainPolarity,
    VerifyGainFine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GainStabCmd {
    DisableGainStab,
    EnableGainStab,
    InitializeGainStab,
    SetGainChannel,
    SetGainWidth,
    ShowGainChannel,
    ShowGainStab,
    ShowGainWidth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HvCmd {
    DisableHv,
    EnableHv,
    SetHv,
    ShowHv,
    ShowHvActual,
    ShowHvPolarity,
    ShowHvTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdentityCmd {
    Configuration,
    ConfigurationMask,
    Device,
    Features,
    Nai,
    Radix,
    Remote,
    Segment,
    Snum,
    StatusLogic,
    Version,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IoCmd {
    SetAuxIo,
    SetDelaySample,
    SetGate,
    SetRoiSample,
    SetTriggerSample,
    ShowAuxIo,
    ShowDelaySample,
    ShowGate,
    ShowLengthSample,
    ShowRoiSample,
    ShowTimeSample,
    ShowTriggerSample,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListCmd {
    GainAdjustment,
    GainConversion,
    GainFine,
    Gate,
    Hv,
    RoiSample,
    Shaping,
    ShapingRisetime,
    TriggerSample,
    ZeroAdjustment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeCmd {
    SetModeList,
    SetModePha,
    SetModeSample,
    SetModeTest,
    ShowMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PurCmd {
    DisablePur,
    EnablePur,
    SetInspWidth,
    SetProtWidth,
    SetPur,
    ShowInspWidth,
    ShowProtWidth,
    ShowPur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoiCmd {
    ClearRoi,
    SetRoi,
    SetWindow,
    ShowNext,
    ShowRoi,
    ShowWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapingCmd {
    SetShaping,
    SetShapingFlattop,
    SetShapingRisetime,
    ShowShaping,
    ShowShapingFlattop,
    ShowShapingRisetime,
    VerifyShapingRisetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatsCmd {
    Integral,
    MonitorLabel,
    MonitorMaximum,
    MonitorValue,
    Peak,
    PeakChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimerCmd {
    SetLivePreset,
    SetTruePreset,
    ShowActive,
    ShowLive,
    ShowLivePreset,
    ShowLiveRemaining,
    ShowStatus,
    ShowTrue,
    ShowTruePreset,
    ShowTrueRemaining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsbAsciiCmd {
    Acq(AcqCmd),
    Disc(DiscCmd),
    Gain(GainCmd),
    GainStab(GainStabCmd),
    Hv(HvCmd),
    Identity(IdentityCmd),
    Io(IoCmd),
    List(ListCmd),
    Mode(ModeCmd),
    NoOp,
    Pur(PurCmd),
    Roi(RoiCmd),
    Shaping(ShapingCmd),
    Stats(StatsCmd),
    Timer(TimerCmd),
    ZeroStab(ZeroStabCmd),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZeroStabCmd {
    DisableZeroStab,
    EnableZeroStab,
    InitializeZeroStab,
    SetZeroChannel,
    SetZeroWidth,
    ShowZeroChannel,
    ShowZeroStab,
    ShowZeroWidth,
}

impl From<DigiBaseError> for DispatchExit {
    fn from(err: DigiBaseError) -> Self {
        Self::Client(err)
    }
}

impl From<AsciiResponse> for DispatchExit {
    fn from(resp: AsciiResponse) -> Self {
        Self::Protocol(resp)
    }
}

impl<T: UsbTransport> DigiBaseUsb<T> {
    async fn dispatch_acq(
        &self,
        cmd: AcqCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            AcqCmd::Clear => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().clear().await?;
            }
            AcqCmd::ClearAll => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().clear_all().await?;
            }
            AcqCmd::ClearCounters => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().clear_counters().await?;
            }
            AcqCmd::ClearData => {
                let args = validate_arities(line, &[0, 2])?;
                if !args.is_empty() {
                    let (start, len) = parse_two_u16(args)?;
                    if start >= USB_PHA_CHANNELS
                        || u32::from(start).saturating_add(u32::from(len))
                            > u32::from(USB_PHA_CHANNELS)
                    {
                        return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                    }
                }
                self.acquisition().clear_data().await?;
            }
            AcqCmd::ClearPresets => {
                validate_arg_count(line, 0, 0)?;
                self.presets().clear_all().await?;
            }
            AcqCmd::Initialize => {
                validate_arg_count(line, 0, 0)?;
                self.state().initialize().await?;
            }
            AcqCmd::Reset => {
                validate_arg_count(line, 0, 0)?;
                self.fpga().reset().await?;
            }
            AcqCmd::Sample => {
                validate_arg_count(line, 0, 0)?;
                self.insight().read_waveform().await?;
            }
            AcqCmd::Start => {
                validate_arg_count(line, 0, 1)?;
                self.acquisition().start().await?;
            }
            AcqCmd::Stop => {
                validate_arg_count(line, 0, 1)?;
                self.acquisition().stop().await?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_ascii(&self, command: &str) -> Result<AsciiResponse> {
        let line = match parse_line(command) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let Some(cmd) = match_command(USB_CMD_TABLE, &line.tokens) else {
            return Ok(AsciiResponse::error(
                ERR_MACRO_SYNTAX,
                ERR_MICRO_UNRECOGNIZED,
            ));
        };

        let outcome = match cmd {
            UsbAsciiCmd::Acq(sub) => self.dispatch_acq(sub, &line).await,
            UsbAsciiCmd::Disc(sub) => self.dispatch_disc(sub, &line).await,
            UsbAsciiCmd::Gain(sub) => self.dispatch_gain(sub, &line).await,
            UsbAsciiCmd::GainStab(sub) => self.dispatch_gain_stab(sub, &line).await,
            UsbAsciiCmd::Hv(sub) => self.dispatch_hv(sub, &line).await,
            UsbAsciiCmd::Identity(sub) => self.dispatch_identity(sub, &line).await,
            UsbAsciiCmd::Io(sub) => self.dispatch_io(sub, &line).await,
            UsbAsciiCmd::List(sub) => self.dispatch_list(sub, &line).await,
            UsbAsciiCmd::Mode(sub) => self.dispatch_mode(sub, &line).await,
            UsbAsciiCmd::NoOp => validate_arg_count(&line, 0, 1)
                .map(|_| AsciiResponse::ok(None))
                .map_err(DispatchExit::from),
            UsbAsciiCmd::Pur(sub) => self.dispatch_pur(sub, &line).await,
            UsbAsciiCmd::Roi(sub) => self.dispatch_roi(sub, &line).await,
            UsbAsciiCmd::Shaping(sub) => self.dispatch_shaping(sub, &line).await,
            UsbAsciiCmd::Stats(sub) => self.dispatch_stats(sub, &line).await,
            UsbAsciiCmd::Timer(sub) => self.dispatch_timer(sub, &line).await,
            UsbAsciiCmd::ZeroStab(sub) => self.dispatch_zero_stab(sub, &line).await,
        };
        flatten_exit(outcome)
    }

    async fn dispatch_disc(
        &self,
        cmd: DiscCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            DiscCmd::SetLld => {
                let ch = parse_single(line, parse_u16_arg)?;
                self.amp().set_lld(ch).await?;
                Ok(AsciiResponse::ok(None))
            }
            DiscCmd::SetUld => {
                let ch = parse_single(line, parse_u16_arg)?;
                self.amp().set_uld(ch).await?;
                Ok(AsciiResponse::ok(None))
            }
            DiscCmd::SetZeroAdjustment => {
                let val = parse_single(line, parse_i16_arg)?;
                self.amp().set_zero_offset(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            DiscCmd::ShowLld => {
                validate_arg_count(line, 0, 0)?;
                let ch = self.amp().lld().await?;
                Ok(AsciiResponse::ok(Some(format_c(ch))))
            }
            DiscCmd::ShowUld => {
                validate_arg_count(line, 0, 0)?;
                let ch = self.amp().uld().await?;
                Ok(AsciiResponse::ok(Some(format_c(ch))))
            }
            DiscCmd::ShowZeroAdjustment => {
                validate_arg_count(line, 0, 0)?;
                let off = self.amp().zero_offset_actual().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "ZERO_ADJ",
                    i32::from(off),
                ))))
            }
        }
    }

    async fn dispatch_gain(
        &self,
        cmd: GainCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            GainCmd::SetGainConversion => {
                let conv = parse_single(line, parse_u16_arg)?;
                if conv != USB_PHA_CHANNELS {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                Ok(AsciiResponse::ok(None))
            }
            GainCmd::SetGainFine => {
                let gain = parse_single(line, parse_f64_arg)?;
                let outcome = self.amp().set_fine_gain(gain).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            GainCmd::ShowGainAdjustment => {
                validate_arg_count(line, 0, 0)?;
                let pct = self.amp().gain_adjustment_percent().await?;
                Ok(AsciiResponse::ok(Some(format_long("GAIN_ADJ", pct))))
            }
            GainCmd::ShowGainConversion => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_c(USB_PHA_CHANNELS))))
            }
            GainCmd::ShowGainFine => {
                validate_arg_count(line, 0, 0)?;
                let gain = self.amp().fine_gain().await?;
                Ok(AsciiResponse::ok(Some(format_float("GAIN_FINE", gain))))
            }
            GainCmd::ShowGainPolarity => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_f("POS"))))
            }
            GainCmd::VerifyGainFine => {
                let (val, delta) = parse_verify_args(line)?;
                let stepped = f64::from(delta)
                    .mul_add(FINE_GAIN_STEP, val)
                    .clamp(FINE_GAIN_MIN, FINE_GAIN_MAX);
                let (_, outcome) = fine_gain_to_raw(stepped)?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "GAIN_FINE",
                    outcome.applied,
                ))))
            }
        }
    }

    async fn dispatch_gain_stab(
        &self,
        cmd: GainStabCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            GainStabCmd::DisableGainStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().set_gain_enabled(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            GainStabCmd::EnableGainStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().set_gain_enabled(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            GainStabCmd::InitializeGainStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().initialize_gain().await?;
                Ok(AsciiResponse::ok(None))
            }
            GainStabCmd::SetGainChannel => {
                let center = parse_single(line, parse_u16_arg)?;
                let mut inner = self.inner.lock().await;
                inner
                    .rmw_state(|state| {
                        if (state.control & CTRL_GAIN_STAB_EN) != 0 {
                            return Err(DigiBaseError::CommandRejected {
                                macro_code: ERR_MACRO_EXEC,
                                micro_code: ERR_MICRO_STAB_ACTIVE,
                            });
                        }
                        let width = state
                            .gain_stab_max
                            .saturating_sub(state.gain_stab_min)
                            .saturating_add(1);
                        state.set_gain_stabilizer_window(center, width)
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            GainStabCmd::SetGainWidth => {
                let width = parse_single(line, parse_u16_arg)?;
                let mut inner = self.inner.lock().await;
                inner
                    .rmw_state(|state| {
                        if (state.control & CTRL_GAIN_STAB_EN) != 0 {
                            return Err(DigiBaseError::CommandRejected {
                                macro_code: ERR_MACRO_EXEC,
                                micro_code: ERR_MICRO_STAB_ACTIVE,
                            });
                        }
                        state.set_gain_stabilizer_window(state.gain_stab_mid, width)
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            GainStabCmd::ShowGainChannel => {
                validate_arg_count(line, 0, 0)?;
                let (_, mid, _) = self.stabilizer().gain_bounds().await?;
                Ok(AsciiResponse::ok(Some(format_c(mid))))
            }
            GainStabCmd::ShowGainStab => {
                validate_arg_count(line, 0, 0)?;
                let status = self.stabilizer().status().await?;
                Ok(AsciiResponse::ok(Some(format_bool(status.gain.enabled))))
            }
            GainStabCmd::ShowGainWidth => {
                validate_arg_count(line, 0, 0)?;
                let (min, _, max) = self.stabilizer().gain_bounds().await?;
                Ok(AsciiResponse::ok(Some(format_c(
                    max.saturating_sub(min).saturating_add(1),
                ))))
            }
        }
    }

    async fn dispatch_hv(
        &self,
        cmd: HvCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            HvCmd::DisableHv => {
                validate_arg_count(line, 0, 0)?;
                self.hv().set_enabled(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvCmd::EnableHv => {
                validate_arg_count(line, 0, 0)?;
                self.hv().set_enabled(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvCmd::SetHv => {
                let volts = parse_single(line, parse_f64_arg)?;
                self.hv().set_target(volts).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvCmd::ShowHv => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                if (state.control & CTRL_HV_EN) != 0 {
                    let hv = self.hv().status().await?;
                    let volts = round_nonneg_f64_to_u16(hv.actual_volts);
                    Ok(AsciiResponse::ok(Some(format_d(volts, 6))))
                } else {
                    Ok(AsciiResponse::ok(Some(format_d(
                        state.hv_target_volts_rounded(),
                        2,
                    ))))
                }
            }
            HvCmd::ShowHvActual => {
                validate_arg_count(line, 0, 0)?;
                let hv = self.hv().status().await?;
                let volts = round_nonneg_f64_to_u16(hv.actual_volts);
                let stat = if hv.enabled { 6 } else { 2 };
                Ok(AsciiResponse::ok(Some(format_d(volts, stat))))
            }
            HvCmd::ShowHvPolarity => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_f("POS"))))
            }
            HvCmd::ShowHvTarget => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let stat = if (state.control & CTRL_HV_EN) != 0 {
                    6
                } else {
                    2
                };
                Ok(AsciiResponse::ok(Some(format_d(
                    state.hv_target_volts_rounded(),
                    stat,
                ))))
            }
        }
    }

    async fn dispatch_identity(
        &self,
        cmd: IdentityCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            IdentityCmd::Configuration => {
                validate_arg_count(line, 0, 0)?;
                let mut body = String::with_capacity(90);
                body.push_str("163840000101024");
                for _ in 0_usize..75_usize {
                    body.push('0');
                }
                Ok(AsciiResponse::ok(Some(format_j(&body))))
            }
            IdentityCmd::ConfigurationMask => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_ulong2(
                    "CONF_MASK",
                    0x7FFF_FFFF,
                    0x8000_0000,
                ))))
            }
            IdentityCmd::Device | IdentityCmd::Segment => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_a(1))))
            }
            IdentityCmd::Features => {
                validate_arg_count(line, 0, 0)?;
                let allow_pur = self.pur().allow_pur().await;
                let mask = if allow_pur {
                    USB_FEATURES_ALLOW_PUR
                } else {
                    USB_FEATURES_NO_PUR
                };
                Ok(AsciiResponse::ok(Some(format_ulong4("FEATURES", mask))))
            }
            IdentityCmd::Nai => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_bool(true))))
            }
            IdentityCmd::Radix => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_f("BIN"))))
            }
            IdentityCmd::Remote => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_bool(false))))
            }
            IdentityCmd::Snum => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_f(
                    self.serial_number().unwrap_or(""),
                ))))
            }
            IdentityCmd::StatusLogic => {
                validate_arg_count(line, 0, 0)?;
                let seu = self.fpga().seu_status().await?;
                Ok(AsciiResponse::ok(Some(format_c(u16::from(seu.raw)))))
            }
            IdentityCmd::Version => {
                validate_arg_count(line, 0, 0)?;
                let ver_str = match self.variant() {
                    DigiBaseUsbVariant::Standard => "DBAS-001".to_owned(),
                    DigiBaseUsbVariant::RadiationHardened => {
                        let mut inner = self.inner.lock().await;
                        let version = fpga::query_rh_version(&mut inner.transport).await?;
                        drop(inner);
                        match version {
                            Some(ver) if ver < 1000 => format!("DBAS-{ver:03}"),
                            _ => "DBAS-001".to_owned(),
                        }
                    }
                };
                Ok(AsciiResponse::ok(Some(format_f(&ver_str))))
            }
        }
    }

    async fn dispatch_io(
        &self,
        cmd: IoCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            IoCmd::SetAuxIo => {
                let val = parse_single(line, parse_u8_arg)?;
                self.aux_io().set_aux_io(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            IoCmd::SetDelaySample => {
                let delay = parse_single(line, parse_u16_arg)?;
                if delay != 0 {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                Ok(AsciiResponse::ok(None))
            }
            IoCmd::SetGate => {
                let ord = parse_single(line, parse_u8_arg)?;
                let Some(bits) = gate_ord_to_aux_ctl(ord) else {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                };
                self.aux_io().set_aux_ctl(bits).await?;
                Ok(AsciiResponse::ok(None))
            }
            IoCmd::SetRoiSample => {
                let mask = parse_single(line, parse_u16_arg)?;
                let Some(bits) = roi_sample_mask_to_bits(mask) else {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                };
                self.insight().set_roi_sample_bits(bits).await?;
                Ok(AsciiResponse::ok(None))
            }
            IoCmd::SetTriggerSample => {
                let raw = parse_single(line, parse_u8_arg)?;
                self.insight().set_trigger_source(raw).await?;
                Ok(AsciiResponse::ok(None))
            }
            IoCmd::ShowAuxIo => {
                validate_arg_count(line, 0, 0)?;
                let val = self.aux_io().aux_io().await?;
                Ok(AsciiResponse::ok(Some(format_c(u16::from(val)))))
            }
            IoCmd::ShowDelaySample => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_c(0))))
            }
            IoCmd::ShowGate => {
                validate_arg_count(line, 0, 0)?;
                let ctl = self.aux_io().aux_ctl().await?;
                Ok(AsciiResponse::ok(Some(format_f(aux_ctl_to_gate_str(ctl)))))
            }
            IoCmd::ShowLengthSample => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_c(256))))
            }
            IoCmd::ShowRoiSample => {
                validate_arg_count(line, 0, 0)?;
                let ctl = self.insight().control().await?;
                Ok(AsciiResponse::ok(Some(format_c(roi_sample_bits_to_mask(
                    ctl,
                )))))
            }
            IoCmd::ShowTimeSample => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "TIME_SAMP",
                    1.0_f64 / 12.0_f64,
                ))))
            }
            IoCmd::ShowTriggerSample => {
                validate_arg_count(line, 0, 0)?;
                let ctl = self.insight().control().await?;
                Ok(AsciiResponse::ok(Some(format_f(
                    trigger_sample_bits_to_str(ctl),
                ))))
            }
        }
    }

    async fn dispatch_list(
        &self,
        cmd: ListCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        validate_arg_count(line, 0, 0)?;
        let text = match cmd {
            ListCmd::GainAdjustment => "GAIN_ADJU -100 100 -100 100",
            ListCmd::GainConversion => "GAIN_CONV 1024",
            ListCmd::GainFine => "GAIN_FINE 0.4 1.2 13107 39322",
            ListCmd::Gate => "GATE Off Coincidence Enable Event",
            ListCmd::Hv => "HV 0 1200 0 960",
            ListCmd::RoiSample => "ROI_SAMP RESV RESV RESV LLD BUSY ULD RESV PKDET",
            ListCmd::Shaping => {
                if self.pur().allow_pur().await {
                    "SHAPING 25 50 75 100 125 150 175"
                } else {
                    "SHAPING 75 100 125 150 175 200"
                }
            }
            ListCmd::ShapingRisetime => "SHAP_RISE 0.42 2.58 5 31",
            ListCmd::TriggerSample => "TRIG_SAMP Enable PeakDet LLD Random",
            ListCmd::ZeroAdjustment => "ZERO_ADJU -100 100 -16384 16383",
        };
        Ok(AsciiResponse::ok(Some(text.to_owned())))
    }

    async fn dispatch_mode(
        &self,
        cmd: ModeCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            ModeCmd::SetModeList => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().set_mode(AcquisitionMode::List).await?;
                Ok(AsciiResponse::ok(None))
            }
            ModeCmd::SetModePha => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().set_mode(AcquisitionMode::Pha).await?;
                Ok(AsciiResponse::ok(None))
            }
            ModeCmd::SetModeSample => {
                validate_arg_count(line, 0, 0)?;
                self.acquisition().set_mode(AcquisitionMode::Sample).await?;
                Ok(AsciiResponse::ok(None))
            }
            ModeCmd::SetModeTest => {
                let bits = parse_single(line, parse_u8_arg)?;
                let mut inner = self.inner.lock().await;
                inner
                    .rmw_state(|state| {
                        if (bits & 0x01) != 0 {
                            state.insight_ctl &= !INSIGHT_WFM_SOURCE;
                        } else {
                            state.insight_ctl |= INSIGHT_WFM_SOURCE;
                        }
                        if (bits & 0x02) != 0 {
                            state.control2 |= CTRL2_FAKE_DATA;
                        } else {
                            state.control2 &= !CTRL2_FAKE_DATA;
                        }
                        if (bits & 0x04) != 0 {
                            state.control2 |= CTRL2_INIT_STROBE;
                        } else {
                            state.control2 &= !CTRL2_INIT_STROBE;
                        }
                        Ok(())
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            ModeCmd::ShowMode => {
                validate_arg_count(line, 0, 0)?;
                let mode = self.acquisition().mode().await?;
                let label = match mode {
                    AcquisitionMode::Pha => "PHA",
                    AcquisitionMode::List => "LIS",
                    AcquisitionMode::Sample => "SAM",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
        }
    }

    async fn dispatch_pur(
        &self,
        cmd: PurCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            PurCmd::DisablePur => {
                validate_arg_count(line, 0, 0)?;
                self.pur().set_enabled(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            PurCmd::EnablePur => {
                validate_arg_count(line, 0, 0)?;
                self.pur().set_enabled(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            PurCmd::SetInspWidth => {
                let us = parse_single(line, parse_f64_arg)?;
                let outcome = self.pur().set_inspect_time_us(us).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            PurCmd::SetProtWidth => {
                let us = parse_single(line, parse_f64_arg)?;
                let outcome = self.pur().set_protect_time_us(us).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            PurCmd::SetPur => {
                let raw = parse_single(line, parse_u8_arg)?;
                if raw > 1 {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                self.pur().set_enabled(raw != 0).await?;
                Ok(AsciiResponse::ok(None))
            }
            PurCmd::ShowInspWidth => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let val = f64::from(state.pur_insp_tim) * 0.0833_f64;
                Ok(AsciiResponse::ok(Some(format_float("INSP_WIDTH", val))))
            }
            PurCmd::ShowProtWidth => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let val = f64::from(state.pur_prot_tim) * 0.0833_f64;
                Ok(AsciiResponse::ok(Some(format_float("PROT_WIDTH", val))))
            }
            PurCmd::ShowPur => {
                validate_arg_count(line, 0, 0)?;
                let enabled = self.pur().enabled().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
        }
    }

    async fn dispatch_roi(
        &self,
        cmd: RoiCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            RoiCmd::ClearRoi => {
                let args = validate_arities(line, &[0, 2])?;
                let (start, len) = if args.is_empty() {
                    let inner = self.inner.lock().await;
                    let range = (
                        usize::from(inner.window_start),
                        usize::from(inner.window_len),
                    );
                    drop(inner);
                    range
                } else {
                    let (start_ch, len_ch) = parse_two_u16(args)?;
                    (usize::from(start_ch), usize::from(len_ch))
                };
                self.rois().clear_range(start, len).await?;
                Ok(AsciiResponse::ok(None))
            }
            RoiCmd::SetRoi => {
                let args = validate_arg_count(line, 2, 2)?;
                let (start, len) = parse_two_u16(args)?;
                self.rois()
                    .set_range(usize::from(start), usize::from(len))
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            RoiCmd::SetWindow => {
                let args = validate_arities(line, &[0, 2])?;
                let (start, len) = if args.is_empty() {
                    (0_u16, USB_PHA_CHANNELS)
                } else {
                    let (start_ch, len_ch) = parse_two_u16(args)?;
                    if len_ch == 0
                        || u32::from(start_ch).saturating_add(u32::from(len_ch))
                            > u32::from(USB_PHA_CHANNELS)
                    {
                        return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                    }
                    (start_ch, len_ch)
                };
                let mut inner = self.inner.lock().await;
                inner.window_start = start;
                inner.window_len = len;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            RoiCmd::ShowNext => {
                validate_arg_count(line, 0, 0)?;
                let mut inner = self.inner.lock().await;
                let (start, width, next) = scan_next_roi(&inner.rois.channels, inner.roi_cursor);
                inner.roi_cursor = next;
                drop(inner);
                Ok(AsciiResponse::ok(Some(format_d(start, width))))
            }
            RoiCmd::ShowRoi => {
                validate_arg_count(line, 0, 0)?;
                let mut inner = self.inner.lock().await;
                let (start, width, next) = scan_next_roi(&inner.rois.channels, 0);
                inner.roi_cursor = next;
                drop(inner);
                Ok(AsciiResponse::ok(Some(format_d(start, width))))
            }
            RoiCmd::ShowWindow => {
                validate_arg_count(line, 0, 0)?;
                let inner = self.inner.lock().await;
                let resp = format_d(inner.window_start, inner.window_len);
                drop(inner);
                Ok(AsciiResponse::ok(Some(resp)))
            }
        }
    }

    async fn dispatch_shaping(
        &self,
        cmd: ShapingCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            ShapingCmd::SetShaping => {
                let ord = parse_single(line, parse_u8_arg)?;
                let mut inner = self.inner.lock().await;
                let allow_pur = inner.allow_pur;
                let raw = shaping_ordinal_to_raw(ord, allow_pur)?;
                inner
                    .rmw_state_with_shaping_pulse(|state| {
                        state.width = (state.width & WIDTH_FLATTOP_MASK) | (raw & WIDTH_RISE_MASK);
                        Ok(())
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            ShapingCmd::SetShapingFlattop => {
                let raw = parse_single(line, parse_u8_arg)?;
                self.amp().set_shaping_flattop_raw(raw).await?;
                Ok(AsciiResponse::ok(None))
            }
            ShapingCmd::SetShapingRisetime => {
                let us = parse_single(line, parse_f64_arg)?;
                let outcome = self.amp().set_pulse_width_us(us).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            ShapingCmd::ShowShaping => {
                validate_arg_count(line, 0, 0)?;
                let mut inner = self.inner.lock().await;
                let state = inner.refresh_state().await?;
                let ord = shaping_raw_to_ordinal(state.width, inner.allow_pur);
                drop(inner);
                Ok(AsciiResponse::ok(Some(format_c(u16::from(ord)))))
            }
            ShapingCmd::ShowShapingFlattop => {
                validate_arg_count(line, 0, 0)?;
                let flat = self.amp().shaping_flattop_raw().await?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "SHAP_FLAT",
                    f64::from(flat),
                ))))
            }
            ShapingCmd::ShowShapingRisetime => {
                validate_arg_count(line, 0, 0)?;
                let raw = self.amp().pulse_width_raw().await?;
                let val = f64::from(raw) * 0.083_33_f64;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_RISE", val))))
            }
            ShapingCmd::VerifyShapingRisetime => {
                let (val, delta) = parse_verify_args(line)?;
                let stepped = f64::from(delta)
                    .mul_add(0.08_f64, val)
                    .clamp(0.42_f64, 2.48_f64);
                let steps = ((stepped - 0.42_f64) / 0.08_f64).round();
                let verified = steps.mul_add(0.08_f64, 0.42_f64).clamp(0.42_f64, 2.48_f64);
                Ok(AsciiResponse::ok(Some(format_float("SHAP_RISE", verified))))
            }
        }
    }

    async fn dispatch_stats(
        &self,
        cmd: StatsCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            StatsCmd::Integral => {
                let (sum, _, _) = self.measure_spectrum_window(line).await?;
                Ok(AsciiResponse::ok(Some(format_g(sum))))
            }
            StatsCmd::MonitorLabel => {
                let idx = parse_single(line, parse_u8_arg)?;
                let label = match idx {
                    0 => "Enable Counter",
                    1 => "Aux0 Counter",
                    2 => "Aux1 Counter",
                    _ => return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG)),
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
            StatsCmd::MonitorMaximum => {
                validate_arg_count(line, 0, 0)?;
                Ok(AsciiResponse::ok(Some(format_long("MAX", 2))))
            }
            StatsCmd::MonitorValue => {
                let idx = parse_single(line, parse_u8_arg)?;
                if idx > 2 {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                let (en_cnt, aux0, aux1) = self.aux_io().counters().await?;
                let val = match idx {
                    0 => en_cnt,
                    1 => aux0,
                    _ => aux1,
                };
                Ok(AsciiResponse::ok(Some(format_f(&val.to_string()))))
            }
            StatsCmd::Peak => {
                let (_, peak_val, _) = self.measure_spectrum_window(line).await?;
                Ok(AsciiResponse::ok(Some(format_g(peak_val))))
            }
            StatsCmd::PeakChannel => {
                let (_, _, peak_ch) = self.measure_spectrum_window(line).await?;
                Ok(AsciiResponse::ok(Some(format_c(peak_ch))))
            }
        }
    }

    async fn dispatch_timer(
        &self,
        cmd: TimerCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            TimerCmd::SetLivePreset => {
                let ticks = parse_single(line, parse_u32_arg)?;
                let dur = Duration::from_millis(u64::from(ticks).saturating_mul(TIME_TICK_MS));
                self.presets().set_live_time(dur).await?;
                Ok(AsciiResponse::ok(None))
            }
            TimerCmd::SetTruePreset => {
                let ticks = parse_single(line, parse_u32_arg)?;
                let dur = Duration::from_millis(u64::from(ticks).saturating_mul(TIME_TICK_MS));
                self.presets().set_real_time(dur).await?;
                Ok(AsciiResponse::ok(None))
            }
            TimerCmd::ShowActive => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let active = u16::from((state.status & STATUS_RUNNING) != 0);
                Ok(AsciiResponse::ok(Some(format_c(active))))
            }
            TimerCmd::ShowLive => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                Ok(AsciiResponse::ok(Some(format_g(state.live_time))))
            }
            TimerCmd::ShowLivePreset => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                Ok(AsciiResponse::ok(Some(format_g(state.lt_preset))))
            }
            TimerCmd::ShowLiveRemaining => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let rem = state.lt_preset.saturating_sub(state.live_time);
                Ok(AsciiResponse::ok(Some(format_g(rem))))
            }
            TimerCmd::ShowStatus => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let active = u16::from((state.status & STATUS_RUNNING) != 0);
                let hw_stat = if (state.control & CTRL_HV_EN) != 0 {
                    6
                } else {
                    2
                };
                Ok(AsciiResponse::ok(Some(format_m(
                    state.live_time,
                    state.real_time,
                    active,
                    hw_stat,
                ))))
            }
            TimerCmd::ShowTrue => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                Ok(AsciiResponse::ok(Some(format_g(state.real_time))))
            }
            TimerCmd::ShowTruePreset => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                Ok(AsciiResponse::ok(Some(format_g(state.rt_preset))))
            }
            TimerCmd::ShowTrueRemaining => {
                validate_arg_count(line, 0, 0)?;
                let state = self.state().refresh().await?;
                let rem = state.rt_preset.saturating_sub(state.real_time);
                Ok(AsciiResponse::ok(Some(format_g(rem))))
            }
        }
    }

    async fn dispatch_zero_stab(
        &self,
        cmd: ZeroStabCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            ZeroStabCmd::DisableZeroStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().set_zero_enabled(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            ZeroStabCmd::EnableZeroStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().set_zero_enabled(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            ZeroStabCmd::InitializeZeroStab => {
                validate_arg_count(line, 0, 0)?;
                self.stabilizer().initialize_zero().await?;
                Ok(AsciiResponse::ok(None))
            }
            ZeroStabCmd::SetZeroChannel => {
                let center = parse_single(line, parse_u16_arg)?;
                let mut inner = self.inner.lock().await;
                inner
                    .rmw_state(|state| {
                        if (state.control & CTRL_ZERO_STAB_EN) != 0 {
                            return Err(DigiBaseError::CommandRejected {
                                macro_code: ERR_MACRO_EXEC,
                                micro_code: ERR_MICRO_STAB_ACTIVE,
                            });
                        }
                        let width = state
                            .off_stab_max
                            .saturating_sub(state.off_stab_min)
                            .saturating_add(1);
                        state.set_zero_stabilizer_window(center, width)
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            ZeroStabCmd::SetZeroWidth => {
                let width = parse_single(line, parse_u16_arg)?;
                let mut inner = self.inner.lock().await;
                inner
                    .rmw_state(|state| {
                        if (state.control & CTRL_ZERO_STAB_EN) != 0 {
                            return Err(DigiBaseError::CommandRejected {
                                macro_code: ERR_MACRO_EXEC,
                                micro_code: ERR_MICRO_STAB_ACTIVE,
                            });
                        }
                        state.set_zero_stabilizer_window(state.off_stab_mid, width)
                    })
                    .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            ZeroStabCmd::ShowZeroChannel => {
                validate_arg_count(line, 0, 0)?;
                let (_, mid, _) = self.stabilizer().zero_bounds().await?;
                Ok(AsciiResponse::ok(Some(format_c(mid))))
            }
            ZeroStabCmd::ShowZeroStab => {
                validate_arg_count(line, 0, 0)?;
                let status = self.stabilizer().status().await?;
                Ok(AsciiResponse::ok(Some(format_bool(status.zero.enabled))))
            }
            ZeroStabCmd::ShowZeroWidth => {
                validate_arg_count(line, 0, 0)?;
                let (min, _, max) = self.stabilizer().zero_bounds().await?;
                Ok(AsciiResponse::ok(Some(format_c(
                    max.saturating_sub(min).saturating_add(1),
                ))))
            }
        }
    }

    async fn measure_spectrum_window(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<(u32, u32, u16), DispatchExit> {
        let (start, len, roi_filter) = self.resolve_spectrum_window(line).await?;
        let spec = self.acquisition().read_spectrum_range(start, len).await?;
        let mut sum: u32 = 0;
        let mut peak_val: u32 = 0;
        let mut peak_ch: u16 = start;
        for (idx, (&count, &is_roi)) in spec.counts.iter().zip(spec.roi_flags.iter()).enumerate() {
            if roi_filter && !is_roi {
                continue;
            }
            sum = sum.saturating_add(count);
            if count > peak_val {
                peak_val = count;
                peak_ch = start.saturating_add(u16::try_from(idx).unwrap_or(u16::MAX));
            }
        }
        Ok((sum, peak_val, peak_ch))
    }

    async fn resolve_spectrum_window(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<(u16, u16, bool), DispatchExit> {
        let args = validate_arities(line, &[0, 2])?;
        if args.is_empty() {
            let inner = self.inner.lock().await;
            let has_rois = inner.rois.count_marked() > 0;
            let window = if has_rois {
                (0_u16, USB_PHA_CHANNELS, true)
            } else {
                (inner.window_start, inner.window_len, false)
            };
            drop(inner);
            return Ok(window);
        }
        let (start, len) = parse_two_u16(args)?;
        if start > MAX_CHANNEL
            || u32::from(start).saturating_add(u32::from(len)) > u32::from(USB_PHA_CHANNELS)
        {
            return Err(DispatchExit::Protocol(AsciiResponse::error(
                ERR_MACRO_EXEC,
                ERR_MICRO_INVALID_ARG,
            )));
        }
        Ok((start, len, false))
    }

    /// Executes a CONNECTIONS-32 ASCII command against this USB `digiBASE` or `digiBASE-RH`
    /// client.
    ///
    /// Commands are matched case-insensitively with whitespace trimming and standard ORTEC
    /// unambiguous prefix abbreviations (e.g., `SH_LI`, `SH_TR`, `ENA_HV`, `DIS_HV`, `SET_LLD`).
    ///
    /// Protocol-level rejections (unrecognized command `%129001082`, invalid parameter
    /// `%131129086`, wrong argument count `%131133081`, device busy `%131135083`, stabilizer
    /// active `%131136084`) return `Ok(AsciiResponse)` with `macro_code != 0`. Hardware
    /// transport, I/O, and [`DigiBaseError::FpgaNotConfigured`] failures propagate as
    /// `Err(DigiBaseError)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::Io`],
    /// [`DigiBaseError::Usb`], [`DigiBaseError::Timeout`], or [`DigiBaseError::Protocol`] on
    /// transport or FPGA-configuration failure.
    pub async fn send_ascii(&self, command: &str) -> Result<AsciiResponse> {
        self.dispatch_ascii(command).await.or_else(map_client_err)
    }
}

const fn aux_ctl_to_gate_str(aux_ctl: u8) -> &'static str {
    match aux_ctl & 0x0F {
        1 => "1COIN",
        3 => "2ENABLE",
        4 => "3EVENT",
        8 => "4TAG",
        _ => "0OFF",
    }
}

fn flatten_exit(
    outcome: std::result::Result<AsciiResponse, DispatchExit>,
) -> Result<AsciiResponse> {
    match outcome {
        Ok(resp) | Err(DispatchExit::Protocol(resp)) => Ok(resp),
        Err(DispatchExit::Client(err)) => map_client_err(err),
    }
}

const fn gate_ord_to_aux_ctl(ord: u8) -> Option<u8> {
    match ord {
        0 => Some(0),
        1 => Some(1),
        2 => Some(3),
        3 => Some(4),
        4 => Some(8),
        _ => None,
    }
}

fn map_client_err(err: DigiBaseError) -> Result<AsciiResponse> {
    match err {
        DigiBaseError::InvalidParameter { .. } => {
            Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
        }
        DigiBaseError::DeviceBusy => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_BUSY)),
        DigiBaseError::CommandRejected {
            macro_code,
            micro_code,
        } => Ok(AsciiResponse::with_status(None, macro_code, micro_code)),
        DigiBaseError::UnsupportedFeature { .. } => Ok(AsciiResponse::error(
            ERR_MACRO_SYNTAX,
            ERR_MICRO_UNRECOGNIZED,
        )),
        other @ (DigiBaseError::DeviceNotFound(_)
        | DigiBaseError::FpgaLoadFailed(_)
        | DigiBaseError::FpgaNotConfigured
        | DigiBaseError::Io(_)
        | DigiBaseError::Protocol(_)
        | DigiBaseError::Timeout(_)
        | DigiBaseError::Usb(_)) => Err(other),
    }
}

fn parse_single<Out>(
    line: &ParsedLine,
    parser: fn(&RawArg) -> std::result::Result<Out, AsciiResponse>,
) -> std::result::Result<Out, DispatchExit> {
    let args = validate_arg_count(line, 1, 1)?;
    let arg = args
        .first()
        .ok_or_else(|| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))?;
    Ok(parser(arg)?)
}

fn parse_two_u16(args: &[RawArg]) -> std::result::Result<(u16, u16), DispatchExit> {
    let [first, second] = args else {
        return Err(DispatchExit::Protocol(AsciiResponse::error(
            ERR_MACRO_EXEC,
            ERR_MICRO_INVALID_ARG,
        )));
    };
    Ok((parse_u16_arg(first)?, parse_u16_arg(second)?))
}

fn parse_verify_args(line: &ParsedLine) -> std::result::Result<(f64, i32), DispatchExit> {
    let args = validate_arg_count(line, 1, 2)?;
    let first = args
        .first()
        .ok_or_else(|| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))?;
    let val = parse_f64_arg(first)?;
    let delta = match args.get(1) {
        Some(second) => parse_i32_arg(second)?,
        None => 0_i32,
    };
    Ok((val, delta))
}

const fn roi_sample_bits_to_mask(bits: u8) -> u16 {
    match bits & INSIGHT_ROI_MASK {
        0 => 0x80,
        1 => 0x10,
        2 => 0x20,
        _ => 0x08,
    }
}

const fn roi_sample_mask_to_bits(mask: u16) -> Option<u8> {
    match mask {
        0x80 => Some(0),
        0x10 => Some(1),
        0x20 => Some(2),
        0x08 => Some(3),
        _ => None,
    }
}

fn round_nonneg_f64_to_u16(value: f64) -> u16 {
    if !value.is_finite() || value <= 0.0_f64 {
        return 0;
    }
    let rounded = (value + 0.5_f64).floor();
    if rounded >= f64::from(u16::MAX) {
        return u16::MAX;
    }
    let bits = rounded.to_bits();
    let exp_bits = (bits >> 52_u32) & 0x7FF;
    if exp_bits < 1023 {
        return 0;
    }
    let shift = exp_bits.saturating_sub(1023);
    if shift >= 16 {
        return u16::MAX;
    }
    let mantissa = (bits & ((1_u64 << 52_u32) - 1)) | (1_u64 << 52_u32);
    let int_val = mantissa >> 52_u64.saturating_sub(shift);
    u16::try_from(int_val).unwrap_or(u16::MAX)
}

const fn trigger_sample_bits_to_str(bits: u8) -> &'static str {
    match (bits & INSIGHT_TRIG_MASK) >> INSIGHT_TRIG_SHIFT {
        0 => "0ENABLE",
        1 => "1PKD",
        2 => "2LLD",
        _ => "3RANDOM",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MockUsbTransport;

    #[tokio::test]
    async fn show_features_matches_exact_masks_with_allow_pur_off_and_on() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        let r_off = client.send_ascii("SHOW_FEATURES").await.unwrap();
        assert!(r_off.is_ok());
        assert_eq!(r_off.status, "%000000069");
        assert_eq!(
            r_off.data.as_deref(),
            Some("FEATURES 02149587261 01619623948 02175271168 00000000040")
        );

        client.pur().set_allow_pur(true).await;
        let r_on = client.send_ascii("show_feat").await.unwrap();
        assert!(r_on.is_ok());
        assert_eq!(
            r_on.data.as_deref(),
            Some("FEATURES 02149587261 01636401164 02175271168 00000000040")
        );
    }

    #[tokio::test]
    async fn show_version_and_status_logic_for_standard_and_rh() {
        let std_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("STD-42");
        let std_client = DigiBaseUsb::from_transport(std_mock, DigiBaseUsbVariant::Standard);

        let v_std = std_client.send_ascii("SHOW_VERSION").await.unwrap();
        assert_eq!(v_std.data.as_deref(), Some("$FDBAS-001"));
        let sn = std_client.send_ascii("SHOW_SNUM").await.unwrap();
        assert_eq!(sn.data.as_deref(), Some("$FSTD-42"));
        let seu_std = std_client.send_ascii("SHOW_STATUS_LOGIC").await.unwrap();
        assert_eq!(seu_std.data.as_deref(), Some(format_c(0).as_str()));

        let mut rh_mock =
            MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened).with_serial("RH-99");
        rh_mock.set_firmware_version(7);
        rh_mock.set_seu_status(3);
        let rh_client = DigiBaseUsb::from_transport(rh_mock, DigiBaseUsbVariant::RadiationHardened);

        let v_rh = rh_client.send_ascii("SHOW_VERSION").await.unwrap();
        assert_eq!(v_rh.data.as_deref(), Some("$FDBAS-007"));
        let seu_rh = rh_client.send_ascii("SHOW_STATUS_LOGIC").await.unwrap();
        assert_eq!(seu_rh.data.as_deref(), Some(format_c(3).as_str()));
    }

    #[tokio::test]
    async fn hv_gain_fine_rounding_lld_and_shaping_commands() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        // HV set/show/enable/disable
        let resp = client.send_ascii("SET_HV 750").await.unwrap();
        assert!(resp.is_ok());
        let tgt = client.send_ascii("SHOW_HV_TARGET").await.unwrap();
        assert_eq!(tgt.data.as_deref(), Some(format_d(750, 2).as_str()));

        let ena = client.send_ascii("ENA_HV").await.unwrap();
        assert!(ena.is_ok());
        let act = client.send_ascii("SHOW_HV_ACTUAL").await.unwrap();
        assert_eq!(act.data.as_deref(), Some(format_d(750, 6).as_str()));
        let hv = client.send_ascii("SHOW_HV").await.unwrap();
        assert_eq!(hv.data.as_deref(), Some(format_d(750, 6).as_str()));

        let dis = client.send_ascii("DIS_HV").await.unwrap();
        assert!(dis.is_ok());
        let hv_off = client.send_ascii("SHOW_HV").await.unwrap();
        assert_eq!(hv_off.data.as_deref(), Some(format_d(750, 2).as_str()));

        // Fine gain exact (0.5) vs rounded (0.7) -> %000064079
        let fg_exact = client.send_ascii("SET_GAIN_FINE 0.5").await.unwrap();
        assert!(fg_exact.is_ok());
        assert_eq!(fg_exact.status, "%000000069");

        let fg_round = client.send_ascii("SET_GAIN_FINE 0.7").await.unwrap();
        assert!(fg_round.is_ok());
        assert_eq!(fg_round.macro_code, 0);
        assert_eq!(fg_round.micro_code, 64);
        assert_eq!(fg_round.status, "%000064079");

        let fg_show = client.send_ascii("SHOW_GAIN_FINE").await.unwrap();
        assert!(fg_show.data.as_deref().unwrap().starts_with("GAIN_FINE "));

        // LLD/ULD abbreviations
        assert!(client.send_ascii("SET_LLD 25").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_LLD").await.unwrap().data.as_deref(),
            Some(format_c(25).as_str())
        );
        assert!(client.send_ascii("SET_ULD 900").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_ULD").await.unwrap().data.as_deref(),
            Some(format_c(900).as_str())
        );

        // Shaping ordinal & flattop
        assert!(client.send_ascii("SET_SHAPING 3").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_SHAPING")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(3).as_str())
        );
        assert!(
            client
                .send_ascii("SET_SHAPING_FLATTOP 4")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_SHAPING_FLATTOP")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("SHAP_FLAT 000000000000004")
        );
    }

    #[tokio::test]
    async fn presets_counters_abbreviations_and_rois() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        mock.hardware_state_mut()
            .get_mut(28..32)
            .expect("live_time bytes")
            .copy_from_slice(&40_u32.to_le_bytes()); // LiveTime = 40 ticks
        mock.hardware_state_mut()
            .get_mut(36..40)
            .expect("real_time bytes")
            .copy_from_slice(&50_u32.to_le_bytes()); // RealTime = 50 ticks
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        // Abbreviated SH_LI / SH_TR
        assert_eq!(
            client.send_ascii("SH_LI").await.unwrap().data.as_deref(),
            Some(format_g(40).as_str())
        );
        assert_eq!(
            client.send_ascii("sh_tr").await.unwrap().data.as_deref(),
            Some(format_g(50).as_str())
        );

        // Presets & remaining
        assert!(
            client
                .send_ascii("SET_LIVE_PRESET 100")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_LIVE_REMAINING")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_g(60).as_str())
        );

        // ROIs: SET_ROI / SHOW_ROI / SHOW_NEXT / CLEAR_ROI
        assert!(client.send_ascii("SET_ROI 10 5").await.unwrap().is_ok());
        assert!(client.send_ascii("SET_ROI 50 10").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_ROI").await.unwrap().data.as_deref(),
            Some(format_d(10, 5).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_NEXT")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(50, 10).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_NEXT")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0).as_str())
        );
        assert!(client.send_ascii("CLEAR_ROI 10 5").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_ROI").await.unwrap().data.as_deref(),
            Some(format_d(50, 10).as_str())
        );
    }

    #[tokio::test]
    async fn window_device_segment_and_lifecycle() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);
        assert!(client.send_ascii("SET_ROI 50 10").await.unwrap().is_ok());

        // Window & Device/Segment session state
        assert_eq!(
            client
                .send_ascii("SHOW_DEVICE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$A001246")
        );
        assert_eq!(
            client
                .send_ascii("SHOW_SEGMENT")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$A001246")
        );
        assert!(
            client
                .send_ascii("SET_WINDOW 100 200")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(100, 200).as_str())
        );

        // START -> busy on CLEAR_ALL -> STOP -> CLEAR_ALL
        assert!(client.send_ascii("START").await.unwrap().is_ok());
        let busy = client.send_ascii("CLEAR_ALL").await.unwrap();
        assert!(!busy.is_ok());
        assert_eq!(busy.status, "%131135083");

        assert!(client.send_ascii("STOP").await.unwrap().is_ok());
        assert!(client.send_ascii("CLEAR_ALL").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_LIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_g(0).as_str())
        );
        assert_eq!(
            client.send_ascii("SHOW_ROI").await.unwrap().data.as_deref(),
            Some(format_d(0, 0).as_str())
        );
    }

    #[tokio::test]
    async fn error_codes_and_unconfigured_fpga_propagation() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        // Unrecognized command -> %129001082
        let unk = client.send_ascii("FOOBAR_BAZ").await.unwrap();
        assert!(!unk.is_ok());
        assert_eq!(unk.status, "%129001082");

        // Invalid range -> %131129086 (including out-of-bounds zero-len spans)
        let bad_hv = client.send_ascii("SET_HV 9999").await.unwrap();
        assert_eq!(bad_hv.status, "%131129086");
        let bad_fg = client.send_ascii("SET_GAIN_FINE 5.0").await.unwrap();
        assert_eq!(bad_fg.status, "%131129086");
        assert_eq!(
            client
                .send_ascii("SHOW_INTEGRAL 1024 0")
                .await
                .unwrap()
                .status,
            "%131129086"
        );
        assert_eq!(
            client.send_ascii("SET_ROI 1024 0").await.unwrap().status,
            "%131129086"
        );

        // Communication errors: %130128084 (bad checksum) & %130129085 (oversized record)
        let bad_cs = client.send_ascii("SET_HV 500 000").await.unwrap();
        assert_eq!(bad_cs.status, "%130128084");
        let too_long = client
            .send_ascii(&format!("SET_HV {}", "1".repeat(600)))
            .await
            .unwrap();
        assert_eq!(too_long.status, "%130129085");

        // Wrong arg count -> %131133081
        let bad_args = client.send_ascii("SET_HV").await.unwrap();
        assert_eq!(bad_args.status, "%131133081");
        let extra_args = client.send_ascii("SET_HV 500 600 700").await.unwrap();
        assert_eq!(extra_args.status, "%131133081");

        // Unconfigured USB FPGA propagates Err(DigiBaseError::FpgaNotConfigured)
        let cold_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
        let cold = DigiBaseUsb::from_transport(cold_mock, DigiBaseUsbVariant::Standard);
        assert!(matches!(
            cold.send_ascii("SHOW_LIVE").await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
    }

    #[tokio::test]
    async fn stabilizer_gain_and_zero_commands() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        // Gain & Zero stabilizers (and %131136084 when modifying while enabled)
        assert!(
            client
                .send_ascii("SET_GAIN_CHANNEL 500")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_GAIN_WIDTH 11")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_CHANNEL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(500).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_WIDTH")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(11).as_str())
        );
        assert!(
            client
                .send_ascii("ENABLE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_STABILIZATION")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$IT")
        );
        assert_eq!(
            client
                .send_ascii("SET_GAIN_CHANNEL 400")
                .await
                .unwrap()
                .status,
            "%131136084"
        );
        assert!(
            client
                .send_ascii("INITIALIZE_GAIN_STABILIZATION")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_STABILIZATION")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$IF")
        );

        assert!(
            client
                .send_ascii("SET_ZERO_CHANNEL 50")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SET_ZERO_WIDTH 7").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_ZERO_ADJUSTMENT -120")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_ZERO_ADJUSTMENT")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("ZERO_ADJ -0000000120")
        );
    }

    #[tokio::test]
    async fn pur_and_pulse_width_commands() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        assert!(client.send_ascii("ENABLE_PUR").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_PUR").await.unwrap().data.as_deref(),
            Some("$IT")
        );
        assert!(client.send_ascii("SET_PUR 0").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_PUR").await.unwrap().data.as_deref(),
            Some("$IF")
        );
        let insp = client.send_ascii("SET_INSP_WIDTH 1.0").await.unwrap();
        assert!(insp.is_ok());
        let prot = client.send_ascii("SET_PROT_WIDTH 3.0").await.unwrap();
        assert!(prot.is_ok());
        assert!(
            client
                .send_ascii("SHOW_INSP_WIDTH")
                .await
                .unwrap()
                .data
                .unwrap()
                .starts_with("INSP_WIDTH ")
        );
        assert!(
            client
                .send_ascii("SHOW_PROT_WIDTH")
                .await
                .unwrap()
                .data
                .unwrap()
                .starts_with("PROT_WIDTH ")
        );
    }

    #[tokio::test]
    async fn gate_aux_insight_and_mode_commands() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        // Gate, Aux IO, Trigger & ROI sample
        assert!(client.send_ascii("SET_GATE 2").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_GATE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$F2ENABLE")
        );
        assert!(client.send_ascii("SET_AUX_IO 42").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_AUX_IO")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(42).as_str())
        );
        assert!(
            client
                .send_ascii("SET_TRIGGER_SAMPLE 2")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_TRIGGER_SAMPLE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$F2LLD")
        );
        assert!(
            client
                .send_ascii("SET_ROI_SAMPLE 16")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_ROI_SAMPLE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(16).as_str())
        );

        // Modes
        assert!(client.send_ascii("SET_MODE_LIST").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_MODE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FLIS")
        );
        assert!(client.send_ascii("SET_MODE_SAMPLE").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_MODE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FSAM")
        );
        assert!(client.send_ascii("SET_MODE_PHA").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_MODE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FPHA")
        );
    }

    #[tokio::test]
    async fn spectrum_stats_monitors_verify_and_list_commands() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        mock.set_pha_channel(100, 50);
        mock.set_pha_channel(101, 200);
        mock.set_pha_channel(102, 75);
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        assert_eq!(
            client
                .send_ascii("SHOW_INTEGRAL 100 3")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_g(325).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_PEAK 100 3")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_g(200).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_PEAK_CHANNEL 100 3")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_c(101).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_MONITOR_LABEL 1")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FAux0 Counter")
        );
        assert!(
            client
                .send_ascii("VERIFY_GAIN_FINE 0.5")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("LIST_GAIN_CONVERSION")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("GAIN_CONV 1024")
        );
    }
}
