//! CONNECTIONS-32 ASCII command adapter ([`DetectiveXUsb::send_ascii`]) implementing the
//! Detective-family ASCII command matrix.
//!
//! # Matching Rules
//! - Leading/trailing ASCII spaces, tabs, and `\r`/`\n` terminators are trimmed.
//! - Command tokens are split on `_` and matched ASCII case-insensitively.
//! - Exact canonical matches take priority, followed by unambiguous ORTEC per-token prefix
//!   matching (`min_lens`). Every command pair in `DETECTIVE_CMD_TABLE` is mathematically
//!   verified to have zero abbreviation collisions.
//! - Arguments may be separated by spaces, tabs, or commas, with optional quoted strings and
//!   an optional trailing 8-bit ORTEC checksum (`ortec_checksum`).
//!
//! # Protocol vs. Transport Error Boundary
//! - Syntax errors / unrecognized commands (`%129001082`), checksum or oversized-record errors
//!   (`%130128084`, `%130129085`), variant-unsupported commands (`%131128085`), invalid
//!   argument values or ranges (`%131129086`), wrong argument counts or rejected stubs
//!   (`%131133081`), busy state (`%131135083`), device [`DetectiveXError::CommandRejected`] replies
//!   (`%<mac><mic><cs>`), and non-fatal step-quantization rounding warnings (`%000064079`) all
//!   return **`Ok(AsciiResponse)`**.
//! - Genuine USB I/O, timeout, disconnection, or malformed wire protocol errors propagate as
//!   **`Err(DetectiveXError)`**.

use crate::ascii_common::{
    CmdSpec, ERR_MACRO_EXEC, ERR_MACRO_SYNTAX, ERR_MICRO_BUSY, ERR_MICRO_INVALID_ARG,
    ERR_MICRO_UNRECOGNIZED, ERR_MICRO_UNSUPPORTED, ERR_MICRO_WRONG_ARGS, ParsedLine, RawArg,
    format_a, format_bool, format_c, format_d, format_f, format_float, format_g, format_j,
    format_long, format_m, format_n, format_ulong2, format_ulong4, match_command, ok_maybe_rounded,
    parse_f64_arg, parse_i32_arg, parse_line, parse_u16_arg, parse_u32_arg, validate_arg_count,
    validate_arities,
};
use crate::error::{DetectiveXError, Result};
use crate::transport::UsbTransport;
use crate::types::{AcquisitionMode, AsciiResponse, Polarity, RetryPolicy};
use crate::usb::DetectiveXUsb;
use crate::usb::controls::{HvShutdownMode, PeakAlignmentMode, SampleTriggerMode};
use crate::usb::data::{MAX_TOTAL_PHA_CHANNELS, PhaView};
use crate::usb::protocol::{
    self, AudioVolume, CalibrationInterval, ClickerSensitivity, CoolerStatus, GateMode,
    HprdsStatus, Vmon3Status, opcodes,
};

#[rustfmt::skip]
const DETECTIVE_CMD_TABLE: &[CmdSpec<DetectiveAsciiCmd>] = &[
    // --- Acquisition & Modes ---
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::Start),                                     parts: &["START"],                               min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::Stop),                                      parts: &["STOP"],                                min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::Clear),                                     parts: &["CLEAR"],                               min_lens: &[2]       },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearCounters),                             parts: &["CLEAR", "COUNTERS"],                   min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearCounters),                             parts: &["CLEAR", "COUNTER"],                    min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearData),                                 parts: &["CLEAR", "DATA"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearAll),                                  parts: &["CLEAR", "ALL"],                        min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearPresets),                              parts: &["CLEAR", "PRESETS"],                    min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearPresets),                              parts: &["CLEAR", "PRESET"],                     min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ClearList),                                 parts: &["CLEAR", "LIST"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::SetModePha),                                parts: &["SET", "MODE", "PHA"],                  min_lens: &[2, 2, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::SetModeSample),                             parts: &["SET", "MODE", "SAMPLE"],               min_lens: &[2, 2, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::SetModeList),                               parts: &["SET", "MODE", "LIST"],                 min_lens: &[2, 2, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowMode),                                  parts: &["SHOW", "MODE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowModeMca),                               parts: &["SHOW", "MODE", "MCA"],                 min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowActive),                                parts: &["SHOW", "ACTIVE"],                      min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowActive),                                parts: &["SHOW", "ACTIVE", "DEVICES"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowLive),                                  parts: &["SHOW", "LIVE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowTrue),                                  parts: &["SHOW", "TRUE"],                        min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Acq(AcqCmd::ShowStatus),                                parts: &["SHOW", "STATUS"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowView),                            parts: &["SHOW", "VIEW"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::SetView),                             parts: &["SET", "VIEW"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowIntegral),                        parts: &["SHOW", "INTEGRAL"],                    min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowPeak),                            parts: &["SHOW", "PEAK"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowPeakChannel),                     parts: &["SHOW", "PEAK", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::SetPresetsList),                      parts: &["SET", "PRESETS", "LIST"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowPresetsList),                     parts: &["SHOW", "PRESETS", "LIST"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::SetWindow),                           parts: &["SET", "WINDOW"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowWindow),                          parts: &["SHOW", "WINDOW"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowConfiguration),                   parts: &["SHOW", "CONFIGURATION"],               min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowConfigurationMask),               parts: &["SHOW", "CONFIGURATION", "MASK"],       min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowDevice),                          parts: &["SHOW", "DEVICE"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowSegment),                         parts: &["SHOW", "SEGMENT"],                     min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowRadix),                           parts: &["SHOW", "RADIX"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Window(WindowCmd::ShowRemote),                          parts: &["SHOW", "REMOTE"],                      min_lens: &[2, 3]    },

    // --- High Voltage ---
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::EnableHv),                                    parts: &["ENABLE", "HV"],                        min_lens: &[1, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::DisableHv),                                   parts: &["DISABLE", "HV"],                       min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetHv),                                       parts: &["SET", "HV"],                           min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHv),                                      parts: &["SHOW", "HV"],                          min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHvActual),                                parts: &["SHOW", "HV", "ACTUAL"],                min_lens: &[2, 2, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHvTarget),                                parts: &["SHOW", "HV", "TARGET"],                min_lens: &[2, 2, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetHvPositive),                               parts: &["SET", "HV", "POSITIVE"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetHvNegative),                               parts: &["SET", "HV", "NEGATIVE"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHvPolarity),                              parts: &["SHOW", "HV", "POLARITY"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHvLimit),                                 parts: &["SHOW", "HV", "LIMIT"],                 min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowShutdownActual),                          parts: &["SHOW", "SHUTDOWN", "ACTUAL"],          min_lens: &[2, 4, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetShutdownTtl),                              parts: &["SET", "SHUTDOWN", "TTL"],              min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetShutdownOrtec),                            parts: &["SET", "SHUTDOWN", "ORTEC"],            min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::SetShutdownSmart),                            parts: &["SET", "SHUTDOWN", "SMART"],            min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowShutdown),                                parts: &["SHOW", "SHUTDOWN"],                    min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ShowHvHealth),                                parts: &["SHOW", "HV", "HEALTH"],                min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ClearHvHealth),                               parts: &["CLEAR", "HV", "HEALTH"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Hv(HvCmd::ListHv),                                      parts: &["LIST", "HV"],                          min_lens: &[3, 2]    },

    // --- Amplifier, Shaping, PZ, BLR, LFR & Gate ---
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetGainFine),                               parts: &["SET", "GAIN", "FINE"],                 min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowGainFine),                              parts: &["SHOW", "GAIN", "FINE"],                min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetGainCoarse),                             parts: &["SET", "GAIN", "COARSE"],               min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowGainCoarse),                            parts: &["SHOW", "GAIN", "COARSE"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetGainConversion),                         parts: &["SET", "GAIN", "CONVERSION"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowGainConversion),                        parts: &["SHOW", "GAIN", "CONVERSION"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetGainFast),                               parts: &["SET", "GAIN", "FAST"],                 min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowGainFast),                              parts: &["SHOW", "GAIN", "FAST"],                min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetLld),                                    parts: &["SET", "LLD"],                          min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetLld),                                    parts: &["SET", "LLDISCRIMINATOR"],              min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowLld),                                   parts: &["SHOW", "LLD"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowLld),                                   parts: &["SHOW", "LLDISCRIMINATOR"],             min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetUld),                                    parts: &["SET", "ULD"],                          min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetUld),                                    parts: &["SET", "ULDISCRIMINATOR"],              min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowUld),                                   parts: &["SHOW", "ULD"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowUld),                                   parts: &["SHOW", "ULDISCRIMINATOR"],             min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetPz),                                     parts: &["SET", "PZ"],                           min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::SetPz),                                     parts: &["SET", "PZADJUST"],                     min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowPz),                                    parts: &["SHOW", "PZ"],                          min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::ShowPz),                                    parts: &["SHOW", "PZADJUST"],                    min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::StartPzAuto),                               parts: &["START", "PZ", "AUTO"],                 min_lens: &[3, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::StartPzAuto),                               parts: &["START", "PZADJUST", "AUTOMATIC"],      min_lens: &[3, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::StopPzAuto),                                parts: &["STOP", "PZ", "AUTO"],                  min_lens: &[3, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::StopPzAuto),                                parts: &["STOP", "PZADJUST", "AUTOMATIC"],       min_lens: &[3, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::EnablePzAuto),                              parts: &["ENABLE", "PZ", "AUTO"],                min_lens: &[1, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::EnablePzAuto),                              parts: &["ENABLE", "PZADJUST", "AUTOMATIC"],     min_lens: &[1, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::DisablePzAuto),                             parts: &["DISABLE", "PZ", "AUTO"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Amp(AmpCmd::DisablePzAuto),                             parts: &["DISABLE", "PZADJUST", "AUTOMATIC"],    min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetBlrestore),                      parts: &["SET", "BLRESTORE"],                    min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowBlrestore),                     parts: &["SHOW", "BLRESTORE"],                   min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::EnableBlrestoreAuto),               parts: &["ENABLE", "BLRESTORE", "AUTOMATIC"],    min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::DisableBlrestoreAuto),              parts: &["DISABLE", "BLRESTORE", "AUTOMATIC"],   min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowBlrestoreAuto),                 parts: &["SHOW", "BLRESTORE", "AUTOMATIC"],      min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::EnableLfr),                         parts: &["ENABLE", "LFR"],                       min_lens: &[1, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::DisableLfr),                        parts: &["DISABLE", "LFR"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowLfr),                           parts: &["SHOW", "LFR"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetInputPositive),                  parts: &["SET", "INPUT", "POSITIVE"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetInputPositive),                  parts: &["SET", "GAIN", "POSITIVE"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetInputNegative),                  parts: &["SET", "INPUT", "NEGATIVE"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetInputNegative),                  parts: &["SET", "GAIN", "NEGATIVE"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowInputPolarity),                 parts: &["SHOW", "INPUT", "POLARITY"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowInputPolarity),                 parts: &["SHOW", "GAIN", "POLARITY"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetShapingRisetime),                parts: &["SET", "SHAPING", "RISETIME"],          min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowShapingRisetime),               parts: &["SHOW", "SHAPING", "RISETIME"],         min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ListShapingRisetime),               parts: &["LIST", "SHAPING", "RISETIME"],         min_lens: &[3, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetShapingFlattop),                 parts: &["SET", "SHAPING", "FLATTOP"],           min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowShapingFlattop),                parts: &["SHOW", "SHAPING", "FLATTOP"],          min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ListShapingFlattop),                parts: &["LIST", "SHAPING", "FLATTOP"],          min_lens: &[3, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetShapingCusp),                    parts: &["SET", "SHAPING", "CUSP"],              min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowShapingCusp),                   parts: &["SHOW", "SHAPING", "CUSP"],             min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetCorrectionFlattop),              parts: &["SET", "CORRECTION", "FLATTOP"],        min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowCorrectionFlattop),             parts: &["SHOW", "CORRECTION", "FLATTOP"],       min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetCorrectionAll),                  parts: &["SET", "CORRECTION", "ALL"],            min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::SetDelayCollection),                parts: &["SET", "DELAY", "COLLECTION"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Shaping(ShapingCmd::ShowDelayCollection),               parts: &["SHOW", "DELAY", "COLLECTION"],         min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::SetGate),                     parts: &["SET", "GATE"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::SetGateOff),                  parts: &["SET", "GATE", "OFF"],                  min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::SetGateCoincident),           parts: &["SET", "GATE", "COINCIDENT"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::SetGateAnticoincident),       parts: &["SET", "GATE", "ANTICOINCIDENT"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::SetGateInhibit),              parts: &["SET", "GATE", "INHIBIT"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ShowGate),                    parts: &["SHOW", "GATE"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListGate),                    parts: &["LIST", "GATE"],                        min_lens: &[3, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListGainCoarse),              parts: &["LIST", "GAIN", "COARSE"],              min_lens: &[3, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListGainConversion),          parts: &["LIST", "GAIN", "CONVERSION"],          min_lens: &[3, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListGainFine),                parts: &["LIST", "GAIN", "FINE"],                min_lens: &[3, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListBlrestore),               parts: &["LIST", "BLRESTORE"],                   min_lens: &[3, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::ListCorrectionFlattop),       parts: &["LIST", "CORRECTION", "FLATTOP"],       min_lens: &[3, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::VerifyShapingRisetime),       parts: &["VERIFY", "SHAPING", "RISETIME"],       min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::VerifyShapingFlattop),        parts: &["VERIFY", "SHAPING", "FLATTOP"],        min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::GateVerify(GateVerifyCmd::VerifyCorrectionFlattop),     parts: &["VERIFY", "CORRECTION", "FLATTOP"],     min_lens: &[2, 4, 3] },

    // --- Presets & Stabilizer ---
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::SetLivePreset),                       parts: &["SET", "LIVE", "PRESET"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowLivePreset),                      parts: &["SHOW", "LIVE", "PRESET"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowLiveRemaining),                   parts: &["SHOW", "LIVE", "REMAINING"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::SetTruePreset),                       parts: &["SET", "TRUE", "PRESET"],               min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowTruePreset),                      parts: &["SHOW", "TRUE", "PRESET"],              min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowTrueRemaining),                   parts: &["SHOW", "TRUE", "REMAINING"],           min_lens: &[2, 2, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::SetIntegralPreset),                   parts: &["SET", "INTEGRAL", "PRESET"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowIntegralPreset),                  parts: &["SHOW", "INTEGRAL", "PRESET"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::SetPeakPreset),                       parts: &["SET", "PEAK", "PRESET"],               min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowPeakPreset),                      parts: &["SHOW", "PEAK", "PRESET"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::EnableOverflowPreset),                parts: &["ENABLE", "OVERFLOW", "PRESET"],        min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::DisableOverflowPreset),               parts: &["DISABLE", "OVERFLOW", "PRESET"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Preset(PresetCmd::ShowOverflowPreset),                  parts: &["SHOW", "OVERFLOW", "PRESET"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::EnableGainStabilizer),                    parts: &["ENABLE", "GAIN", "STABILIZER"],        min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::EnableGainStabilizer),                    parts: &["ENABLE", "GAIN", "STABILIZATION"],     min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::DisableGainStabilizer),                   parts: &["DISABLE", "GAIN", "STABILIZER"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::DisableGainStabilizer),                   parts: &["DISABLE", "GAIN", "STABILIZATION"],    min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowGainStabilizer),                      parts: &["SHOW", "GAIN", "STABILIZER"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowGainStabilizer),                      parts: &["SHOW", "GAIN", "STABILIZATION"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::InitGainStabilizer),                      parts: &["INITIALIZE", "GAIN", "STABILIZATION"], min_lens: &[3, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::EnableZeroStabilizer),                    parts: &["ENABLE", "ZERO", "STABILIZER"],        min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::EnableZeroStabilizer),                    parts: &["ENABLE", "ZERO", "STABILIZATION"],     min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::DisableZeroStabilizer),                   parts: &["DISABLE", "ZERO", "STABILIZER"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::DisableZeroStabilizer),                   parts: &["DISABLE", "ZERO", "STABILIZATION"],    min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowZeroStabilizer),                      parts: &["SHOW", "ZERO", "STABILIZER"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowZeroStabilizer),                      parts: &["SHOW", "ZERO", "STABILIZATION"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::InitZeroStabilizer),                      parts: &["INITIALIZE", "ZERO", "STABILIZATION"], min_lens: &[3, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::SetWindowGain),                           parts: &["SET", "WINDOW", "GAIN"],               min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowWindowGain),                          parts: &["SHOW", "WINDOW", "GAIN"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::SetWindowZero),                           parts: &["SET", "WINDOW", "ZERO"],               min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowWindowZero),                          parts: &["SHOW", "WINDOW", "ZERO"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowGainChannel),                         parts: &["SHOW", "GAIN", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowGainWidth),                           parts: &["SHOW", "GAIN", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::SetGainAdjustment),                       parts: &["SET", "GAIN", "ADJUSTMENT"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowGainAdjustment),                      parts: &["SHOW", "GAIN", "ADJUSTMENT"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowZeroChannel),                         parts: &["SHOW", "ZERO", "CHANNEL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowZeroWidth),                           parts: &["SHOW", "ZERO", "WIDTH"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::SetZeroAdjustment),                       parts: &["SET", "ZERO", "ADJUSTMENT"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowZeroAdjustment),                      parts: &["SHOW", "ZERO", "ADJUSTMENT"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::SetPeakAlignment),                        parts: &["SET", "PEAK", "ALIGNMENT"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Stab(StabCmd::ShowPeakAlignment),                       parts: &["SHOW", "PEAK", "ALIGNMENT"],           min_lens: &[2, 3, 3] },

    // --- Cooler, Telemetry, HPRDS & VMON3 ---
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowDetectorTemperature),             parts: &["SHOW", "DETECTOR", "TEMPERATURE"],     min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowCoolerStatus),                    parts: &["SHOW", "COOLER", "STATUS"],            min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowStatusCooler),                    parts: &["SHOW", "STATUS", "COOLER"],            min_lens: &[2, 3, 4] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowVmon),                            parts: &["SHOW", "VMON"],                        min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowVmonBinary),                      parts: &["SHOW", "VMON", "BINARY"],              min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowVmon3),                           parts: &["SHOW", "VMON3"],                       min_lens: &[2, 5]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowHprds),                           parts: &["SHOW", "HPRDS"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowHprdsBinary),                     parts: &["SHOW", "HPRDS", "BINARY"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::SetSetpointCooler),                   parts: &["SET", "SETPOINT", "COOLER"],           min_lens: &[2, 3, 4] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::SetVoltageCooler),                    parts: &["SET", "VOLTAGE", "COOLER"],            min_lens: &[2, 4, 4] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::EnableCooler),                        parts: &["ENABLE", "COOLER"],                    min_lens: &[1, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::DisableCooler),                       parts: &["DISABLE", "COOLER"],                   min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowCooler),                          parts: &["SHOW", "COOLER"],                      min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowCrm),                             parts: &["SHOW", "CRM"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowDose),                            parts: &["SHOW", "DOSE"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowNeutronCount),                    parts: &["SHOW", "NEUTRON", "COUNT"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowBatteryLife),                     parts: &["SHOW", "BATTERY", "LIFE"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Cooler(CoolerCmd::ShowGps),                             parts: &["SHOW", "GPS"],                         min_lens: &[2, 3]    },

    // --- Nuclide ID, Audio, InSight, ROIs & System ---
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::EnableNuclide),           parts: &["ENABLE", "NUCLIDE"],                   min_lens: &[1, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::DisableNuclide),          parts: &["DISABLE", "NUCLIDE"],                  min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowNuclide),             parts: &["SHOW", "NUCLIDE"],                     min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ClearNuclideAll),         parts: &["CLEAR", "NUCLIDE", "ALL"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::DoId),                    parts: &["DO", "ID"],                            min_lens: &[2, 2]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowIsotopeCount),        parts: &["SHOW", "ISOTOPE", "COUNT"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowIsotope),             parts: &["SHOW", "ISOTOPE"],                     min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowReportLines),         parts: &["SHOW", "REPORT", "LINES"],             min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowReport),              parts: &["SHOW", "REPORT"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowCalibrationInterval), parts: &["SHOW", "CALIBRATION", "INTERVAL"],     min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetCalibrationInterval),  parts: &["SET", "CALIBRATION", "INTERVAL"],      min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::EnableCalibrationAuto),   parts: &["ENABLE", "CALIBRATION", "AUTOMATIC"],  min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::DisableCalibrationAuto),  parts: &["DISABLE", "CALIBRATION", "AUTOMATIC"], min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowCalibrationAuto),     parts: &["SHOW", "CALIBRATION", "AUTOMATIC"],    min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetVolumeHeadphone),      parts: &["SET", "VOLUME", "HEADPHONE"],          min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetVolumeHeadphone),      parts: &["SET", "HEADPHONE", "VOLUME"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowVolumeHeadphone),     parts: &["SHOW", "VOLUME", "HEADPHONE"],         min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowVolumeHeadphone),     parts: &["SHOW", "HEADPHONE", "VOLUME"],         min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetVolumeSpeaker),        parts: &["SET", "VOLUME", "SPEAKER"],            min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetVolumeSpeaker),        parts: &["SET", "SPEAKER", "VOLUME"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowVolumeSpeaker),       parts: &["SHOW", "VOLUME", "SPEAKER"],           min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowVolumeSpeaker),       parts: &["SHOW", "SPEAKER", "VOLUME"],           min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::SetClickerSensitivity),   parts: &["SET", "CLICKER", "SENSITIVITY"],       min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowClickerSensitivity),  parts: &["SHOW", "CLICKER", "SENSITIVITY"],      min_lens: &[2, 4, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::EnableClicker),           parts: &["ENABLE", "CLICKER"],                   min_lens: &[1, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::DisableClicker),          parts: &["DISABLE", "CLICKER"],                  min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::NuclideAudio(NuclideAudioCmd::ShowClicker),             parts: &["SHOW", "CLICKER"],                     min_lens: &[2, 4]    },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetRoi),                            parts: &["SET", "ROI"],                          min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ClearRoi),                          parts: &["CLEAR", "ROI"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowRoi),                           parts: &["SHOW", "ROI"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowNextRoi),                       parts: &["SHOW", "NEXT"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowNextRoi),                       parts: &["SHOW", "NEXT", "ROI"],                 min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::Sample),                            parts: &["SAMPLE"],                              min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowThresholdAutomatic),            parts: &["SHOW", "THRESHOLD", "AUTOMATIC"],      min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::EnableThresholdAutomatic),          parts: &["ENABLE", "THRESHOLD", "AUTOMATIC"],    min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::DisableThresholdAutomatic),         parts: &["DISABLE", "THRESHOLD", "AUTOMATIC"],   min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowThresholdNegative),             parts: &["SHOW", "THRESHOLD", "NEGATIVE"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowThresholdPositive),             parts: &["SHOW", "THRESHOLD", "POSITIVE"],       min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetThresholdNegative),              parts: &["SET", "THRESHOLD", "NEGATIVE"],        min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetThresholdPositive),              parts: &["SET", "THRESHOLD", "POSITIVE"],        min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetTriggerSample),                  parts: &["SET", "TRIGGER", "SAMPLE"],            min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowTriggerSample),                 parts: &["SHOW", "TRIGGER", "SAMPLE"],           min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetDelaySample),                    parts: &["SET", "DELAY", "SAMPLE"],              min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowDelaySample),                   parts: &["SHOW", "DELAY", "SAMPLE"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetLengthSample),                   parts: &["SET", "LENGTH", "SAMPLE"],             min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowLengthSample),                  parts: &["SHOW", "LENGTH", "SAMPLE"],            min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::SetRoiSample),                      parts: &["SET", "ROI", "SAMPLE"],                min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::Insight(InsightCmd::ShowRoiSample),                     parts: &["SHOW", "ROI", "SAMPLE"],               min_lens: &[2, 3, 2] },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowVersion),                         parts: &["SHOW", "VERSION"],                     min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowVersionLogic),                    parts: &["SHOW", "VERSION", "LOGIC"],            min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowSnum),                            parts: &["SHOW", "SNUM"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowFeatures),                        parts: &["SHOW", "FEATURES"],                    min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowDate),                            parts: &["SHOW", "DATE"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::SetDate),                             parts: &["SET", "DATE"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowTime),                            parts: &["SHOW", "TIME"],                        min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::SetTime),                             parts: &["SET", "TIME"],                         min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowDataApplication),                 parts: &["SHOW", "DATA", "APPLICATION"],         min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::SetDataApplication),                  parts: &["SET", "DATA", "APPLICATION"],          min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::System(SystemCmd::ShowSpectrumCount),                   parts: &["SHOW", "SPECTRUM", "COUNT"],           min_lens: &[2, 4, 3] },

    // --- Explicitly rejected stubs (0x83/0x85 -> %131133081) ---
    CmdSpec { id: DetectiveAsciiCmd::RejectedStub,                                           parts: &["READ"],                                min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::RejectedStub,                                           parts: &["WRITE"],                               min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::RejectedStub,                                           parts: &["SHOW", "MARKER"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::RejectedStub,                                           parts: &["TEST", "PZADJUST"],                    min_lens: &[3, 2]    },

    // --- Benign no-ops ---
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["COMPUTER"],                            min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["TERMINAL"],                            min_lens: &[3]       },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["ENABLE", "REMOTE"],                    min_lens: &[1, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["DISABLE", "REMOTE"],                   min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["RESET", "REMOTE"],                     min_lens: &[3, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["SET", "DEVICE"],                       min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["SET", "SEGMENT"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["SET", "DISPLAY"],                      min_lens: &[2, 3]    },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["SET", "RADIX", "BINARY"],              min_lens: &[2, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["ENABLE", "TRIGGER", "SPECTRUM"],       min_lens: &[1, 3, 3] },
    CmdSpec { id: DetectiveAsciiCmd::NoOp,                                                   parts: &["DISABLE", "TRIGGER", "SPECTRUM"],      min_lens: &[2, 3, 3] },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcqAction {
    Clear,
    ClearAll,
    ClearCounters,
    ClearData,
    ClearList,
    ClearPresets,
    SetModeList,
    SetModePha,
    SetModeSample,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcqCmd {
    Clear,
    ClearAll,
    ClearCounters,
    ClearData,
    ClearList,
    ClearPresets,
    SetModeList,
    SetModePha,
    SetModeSample,
    ShowActive,
    ShowLive,
    ShowMode,
    ShowModeMca,
    ShowStatus,
    ShowTrue,
    Start,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcqQuery {
    ShowActive,
    ShowLive,
    ShowMode,
    ShowModeMca,
    ShowStatus,
    ShowTrue,
    Start,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AmpAction {
    DisablePzAuto,
    EnablePzAuto,
    SetGainCoarse,
    SetGainConversion,
    SetGainFast,
    SetGainFine,
    SetLld,
    SetPz,
    SetUld,
    StartPzAuto,
    StopPzAuto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AmpCmd {
    DisablePzAuto,
    EnablePzAuto,
    SetGainCoarse,
    SetGainConversion,
    SetGainFast,
    SetGainFine,
    SetLld,
    SetPz,
    SetUld,
    ShowGainCoarse,
    ShowGainConversion,
    ShowGainFast,
    ShowGainFine,
    ShowLld,
    ShowPz,
    ShowUld,
    StartPzAuto,
    StopPzAuto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AmpQuery {
    GainCoarse,
    GainConversion,
    GainFast,
    GainFine,
    Lld,
    Pz,
    Uld,
}

enum CmdSplit<First, Second> {
    First(First),
    Second(Second),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoolerAction {
    DisableCooler,
    EnableCooler,
    SetSetpointCooler,
    SetVoltageCooler,
    ShowBatteryLife,
    ShowCooler,
    ShowDetectorTemperature,
    ShowDose,
    ShowNeutronCount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoolerCmd {
    DisableCooler,
    EnableCooler,
    SetSetpointCooler,
    SetVoltageCooler,
    ShowBatteryLife,
    ShowCooler,
    ShowCoolerStatus,
    ShowCrm,
    ShowDetectorTemperature,
    ShowDose,
    ShowGps,
    ShowHprds,
    ShowHprdsBinary,
    ShowNeutronCount,
    ShowStatusCooler,
    ShowVmon,
    ShowVmon3,
    ShowVmonBinary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoolerQuery {
    ShowCoolerStatus,
    ShowCrm,
    ShowGps,
    ShowHprds,
    ShowHprdsBinary,
    ShowStatusCooler,
    ShowVmon,
    ShowVmon3,
    ShowVmonBinary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectiveAsciiCmd {
    Acq(AcqCmd),
    Amp(AmpCmd),
    Cooler(CoolerCmd),
    GateVerify(GateVerifyCmd),
    Hv(HvCmd),
    Insight(InsightCmd),
    NoOp,
    NuclideAudio(NuclideAudioCmd),
    Preset(PresetCmd),
    RejectedStub,
    Shaping(ShapingCmd),
    Stab(StabCmd),
    System(SystemCmd),
    Window(WindowCmd),
}

enum DispatchExit {
    Ascii(AsciiResponse),
    Transport(DetectiveXError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateVerifyCmd {
    ListBlrestore,
    ListCorrectionFlattop,
    ListGainCoarse,
    ListGainConversion,
    ListGainFine,
    ListGate,
    SetGate,
    SetGateAnticoincident,
    SetGateCoincident,
    SetGateInhibit,
    SetGateOff,
    ShowGate,
    VerifyCorrectionFlattop,
    VerifyShapingFlattop,
    VerifyShapingRisetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HvAction {
    ClearHvHealth,
    DisableHv,
    EnableHv,
    ListHv,
    SetHv,
    SetHvNegative,
    SetHvPositive,
    SetShutdownOrtec,
    SetShutdownSmart,
    SetShutdownTtl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HvCmd {
    ClearHvHealth,
    DisableHv,
    EnableHv,
    ListHv,
    SetHv,
    SetHvNegative,
    SetHvPositive,
    SetShutdownOrtec,
    SetShutdownSmart,
    SetShutdownTtl,
    ShowHv,
    ShowHvActual,
    ShowHvHealth,
    ShowHvLimit,
    ShowHvPolarity,
    ShowHvTarget,
    ShowShutdown,
    ShowShutdownActual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HvQuery {
    Hv,
    HvActual,
    HvHealth,
    HvLimit,
    HvPolarity,
    HvTarget,
    Shutdown,
    ShutdownActual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsightAction {
    ClearRoi,
    DisableThresholdAutomatic,
    EnableThresholdAutomatic,
    Sample,
    SetDelaySample,
    SetLengthSample,
    SetRoi,
    SetRoiSample,
    SetThresholdNegative,
    SetThresholdPositive,
    SetTriggerSample,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsightCmd {
    ClearRoi,
    DisableThresholdAutomatic,
    EnableThresholdAutomatic,
    Sample,
    SetDelaySample,
    SetLengthSample,
    SetRoi,
    SetRoiSample,
    SetThresholdNegative,
    SetThresholdPositive,
    SetTriggerSample,
    ShowDelaySample,
    ShowLengthSample,
    ShowNextRoi,
    ShowRoi,
    ShowRoiSample,
    ShowThresholdAutomatic,
    ShowThresholdNegative,
    ShowThresholdPositive,
    ShowTriggerSample,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsightQuery {
    DelaySample,
    LengthSample,
    NextRoi,
    Roi,
    RoiSample,
    ThresholdAutomatic,
    ThresholdNegative,
    ThresholdPositive,
    TriggerSample,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NuclideAudioAction {
    ClearNuclideAll,
    DisableCalibrationAuto,
    DisableClicker,
    DisableNuclide,
    DoId,
    EnableCalibrationAuto,
    EnableClicker,
    EnableNuclide,
    SetCalibrationInterval,
    SetClickerSensitivity,
    SetVolumeHeadphone,
    SetVolumeSpeaker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NuclideAudioCmd {
    ClearNuclideAll,
    DisableCalibrationAuto,
    DisableClicker,
    DisableNuclide,
    DoId,
    EnableCalibrationAuto,
    EnableClicker,
    EnableNuclide,
    SetCalibrationInterval,
    SetClickerSensitivity,
    SetVolumeHeadphone,
    SetVolumeSpeaker,
    ShowCalibrationAuto,
    ShowCalibrationInterval,
    ShowClicker,
    ShowClickerSensitivity,
    ShowIsotope,
    ShowIsotopeCount,
    ShowNuclide,
    ShowReport,
    ShowReportLines,
    ShowVolumeHeadphone,
    ShowVolumeSpeaker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NuclideAudioQuery {
    CalibrationAuto,
    CalibrationInterval,
    Clicker,
    ClickerSensitivity,
    Isotope,
    IsotopeCount,
    Nuclide,
    Report,
    ReportLines,
    VolumeHeadphone,
    VolumeSpeaker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresetCmd {
    DisableOverflowPreset,
    EnableOverflowPreset,
    SetIntegralPreset,
    SetLivePreset,
    SetPeakPreset,
    SetTruePreset,
    ShowIntegralPreset,
    ShowLivePreset,
    ShowLiveRemaining,
    ShowOverflowPreset,
    ShowPeakPreset,
    ShowTruePreset,
    ShowTrueRemaining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapingAction {
    DisableBlrestoreAuto,
    DisableLfr,
    EnableBlrestoreAuto,
    EnableLfr,
    SetInputNegative,
    SetInputPositive,
    SetShapingCusp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapingCmd {
    DisableBlrestoreAuto,
    DisableLfr,
    EnableBlrestoreAuto,
    EnableLfr,
    ListShapingFlattop,
    ListShapingRisetime,
    SetBlrestore,
    SetCorrectionAll,
    SetCorrectionFlattop,
    SetDelayCollection,
    SetInputNegative,
    SetInputPositive,
    SetShapingCusp,
    SetShapingFlattop,
    SetShapingRisetime,
    ShowBlrestore,
    ShowBlrestoreAuto,
    ShowCorrectionFlattop,
    ShowDelayCollection,
    ShowInputPolarity,
    ShowLfr,
    ShowShapingCusp,
    ShowShapingFlattop,
    ShowShapingRisetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapingFloatSet {
    Blrestore,
    CorrectionAll,
    CorrectionFlattop,
    DelayCollection,
    ShapingFlattop,
    ShapingRisetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapingQuery {
    FloatSet(ShapingFloatSet),
    ListShapingFlattop,
    ListShapingRisetime,
    ShowBlrestore,
    ShowBlrestoreAuto,
    ShowCorrectionFlattop,
    ShowDelayCollection,
    ShowInputPolarity,
    ShowLfr,
    ShowShapingCusp,
    ShowShapingFlattop,
    ShowShapingRisetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StabAction {
    DisableGainStabilizer,
    DisableZeroStabilizer,
    EnableGainStabilizer,
    EnableZeroStabilizer,
    InitGainStabilizer,
    InitZeroStabilizer,
    SetGainAdjustment,
    SetPeakAlignment,
    SetWindowGain,
    SetWindowZero,
    SetZeroAdjustment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StabCmd {
    DisableGainStabilizer,
    DisableZeroStabilizer,
    EnableGainStabilizer,
    EnableZeroStabilizer,
    InitGainStabilizer,
    InitZeroStabilizer,
    SetGainAdjustment,
    SetPeakAlignment,
    SetWindowGain,
    SetWindowZero,
    SetZeroAdjustment,
    ShowGainAdjustment,
    ShowGainChannel,
    ShowGainStabilizer,
    ShowGainWidth,
    ShowPeakAlignment,
    ShowWindowGain,
    ShowWindowZero,
    ShowZeroAdjustment,
    ShowZeroChannel,
    ShowZeroStabilizer,
    ShowZeroWidth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StabQuery {
    GainAdjustment,
    GainChannel,
    GainStabilizer,
    GainWidth,
    PeakAlignment,
    WindowGain,
    WindowZero,
    ZeroAdjustment,
    ZeroChannel,
    ZeroStabilizer,
    ZeroWidth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SystemCmd {
    SetDataApplication,
    SetDate,
    SetTime,
    ShowDataApplication,
    ShowDate,
    ShowFeatures,
    ShowSnum,
    ShowSpectrumCount,
    ShowTime,
    ShowVersion,
    ShowVersionLogic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowCmd {
    SetPresetsList,
    SetView,
    SetWindow,
    ShowConfiguration,
    ShowConfigurationMask,
    ShowDevice,
    ShowIntegral,
    ShowPeak,
    ShowPeakChannel,
    ShowPresetsList,
    ShowRadix,
    ShowRemote,
    ShowSegment,
    ShowView,
    ShowWindow,
}

impl From<AsciiResponse> for DispatchExit {
    fn from(resp: AsciiResponse) -> Self {
        Self::Ascii(resp)
    }
}

impl From<DetectiveXError> for DispatchExit {
    fn from(err: DetectiveXError) -> Self {
        Self::Transport(err)
    }
}
impl<T: UsbTransport> DetectiveXUsb<T> {
    async fn dispatch_acq(
        &self,
        cmd: AcqCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_acq_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_acq_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_acq_query(query, line).await,
        }
    }

    async fn dispatch_acq_action(
        &self,
        cmd: AcqAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        match cmd {
            AcqAction::Clear => self.acquisition().clear().await?,
            AcqAction::ClearAll => self.acquisition().clear_all().await?,
            AcqAction::ClearCounters => self.acquisition().clear_counters().await?,
            AcqAction::ClearData => self.acquisition().clear_data().await?,
            AcqAction::ClearList => self.list_mode().clear().await?,
            AcqAction::ClearPresets => self.presets().clear_all().await?,
            AcqAction::SetModeList => self.acquisition().set_mode(AcquisitionMode::List).await?,
            AcqAction::SetModePha => self.acquisition().set_mode(AcquisitionMode::Pha).await?,
            AcqAction::SetModeSample => {
                self.acquisition().set_mode(AcquisitionMode::Sample).await?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_acq_query(
        &self,
        cmd: AcqQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            AcqQuery::ShowActive => {
                zero_args(line)?;
                let running = self.acquisition().is_running().await?;
                Ok(AsciiResponse::ok(Some(format_c(u16::from(running)))))
            }
            AcqQuery::ShowLive => self.query_g_u32(line, opcodes::SHOW_LIVE).await,
            AcqQuery::ShowMode => {
                zero_args(line)?;
                let mode = self.acquisition().mode().await?;
                let label = match mode {
                    AcquisitionMode::Pha => "PHA",
                    AcquisitionMode::Sample => "SAM",
                    AcquisitionMode::List => "LIS",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
            AcqQuery::ShowModeMca => {
                zero_args(line)?;
                let active = self.system().in_mca_mode().await?;
                Ok(AsciiResponse::ok(Some(format_bool(active))))
            }
            AcqQuery::ShowStatus => {
                zero_args(line)?;
                let retry = self.idempotent_retry();
                let [live_ticks, true_ticks, active_flag, hv_stat] = {
                    let mut inner = self.inner.lock().await;
                    protocol::query_u32x4(&mut inner.transport, opcodes::SHOW_STATUS, retry).await?
                };
                Ok(AsciiResponse::ok(Some(format_m(
                    live_ticks,
                    true_ticks,
                    mask_u16(active_flag),
                    mask_u16(hv_stat),
                ))))
            }
            AcqQuery::ShowTrue => self.query_g_u32(line, opcodes::SHOW_TRUE).await,
            AcqQuery::Start => {
                zero_or_one_arg(line)?;
                self.acquisition().start().await?;
                Ok(AsciiResponse::ok(None))
            }
            AcqQuery::Stop => {
                zero_or_one_arg(line)?;
                self.acquisition().stop().await?;
                Ok(AsciiResponse::ok(None))
            }
        }
    }

    async fn dispatch_amp(
        &self,
        cmd: AmpCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_amp_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_amp_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_amp_query(query, line).await,
        }
    }

    async fn dispatch_amp_action(
        &self,
        cmd: AmpAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            AmpAction::DisablePzAuto => {
                zero_args(line)?;
                self.amp().set_auto_pz(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::EnablePzAuto => {
                zero_args(line)?;
                self.amp().set_auto_pz(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetGainCoarse => {
                let gain = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_coarse_gain(gain).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetGainConversion => {
                let channels = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_conversion_gain(channels).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetGainFast => {
                let gain = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_fast_gain(gain).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetGainFine => {
                let gain = parse_f64_arg(one_arg(line)?)?;
                let outcome = self.amp().set_fine_gain(gain).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            AmpAction::SetLld => {
                let ch = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_lld(ch).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetPz => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_pole_zero(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::SetUld => {
                let ch = parse_u32_arg(one_arg(line)?)?;
                self.amp().set_uld(ch).await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::StartPzAuto => {
                zero_args(line)?;
                self.amp().start_auto_pz().await?;
                Ok(AsciiResponse::ok(None))
            }
            AmpAction::StopPzAuto => {
                zero_args(line)?;
                self.amp().stop_auto_pz().await?;
                Ok(AsciiResponse::ok(None))
            }
        }
    }

    async fn dispatch_amp_query(
        &self,
        cmd: AmpQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        match cmd {
            AmpQuery::GainCoarse => {
                let gain = self.amp().coarse_gain().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(gain)))))
            }
            AmpQuery::GainConversion => {
                let channels = self.amp().conversion_gain().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(channels)))))
            }
            AmpQuery::GainFast => {
                let gain = self.amp().fast_gain().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(gain)))))
            }
            AmpQuery::GainFine => {
                let gain = self.amp().fine_gain().await?;
                Ok(AsciiResponse::ok(Some(format_float("GAIN_FINE", gain))))
            }
            AmpQuery::Lld => {
                let ch = self.amp().lld().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(ch)))))
            }
            AmpQuery::Pz => {
                let (auto, val) = self.amp().pole_zero().await?;
                let label = if auto { "PZ_ENA" } else { "PZ_DISA" };
                Ok(AsciiResponse::ok(Some(format_long(
                    label,
                    bits_u32_to_i32(val),
                ))))
            }
            AmpQuery::Uld => {
                let ch = self.amp().uld().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(ch)))))
            }
        }
    }

    async fn dispatch_ascii(&self, command: &str) -> Result<AsciiResponse> {
        let line = match parse_line(command) {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };
        let Some(cmd) = match_command(DETECTIVE_CMD_TABLE, &line.tokens) else {
            return Ok(AsciiResponse::error(
                ERR_MACRO_SYNTAX,
                ERR_MICRO_UNRECOGNIZED,
            ));
        };

        let result = match cmd {
            DetectiveAsciiCmd::Acq(sub) => self.dispatch_acq(sub, &line).await,
            DetectiveAsciiCmd::Amp(sub) => self.dispatch_amp(sub, &line).await,
            DetectiveAsciiCmd::Cooler(sub) => self.dispatch_cooler(sub, &line).await,
            DetectiveAsciiCmd::GateVerify(sub) => self.dispatch_gate_verify(sub, &line).await,
            DetectiveAsciiCmd::Hv(sub) => self.dispatch_hv(sub, &line).await,
            DetectiveAsciiCmd::Insight(sub) => self.dispatch_insight(sub, &line).await,
            DetectiveAsciiCmd::NoOp => zero_or_one_arg(&line)
                .map(|_arg| AsciiResponse::ok(None))
                .map_err(DispatchExit::from),
            DetectiveAsciiCmd::NuclideAudio(sub) => self.dispatch_nuclide_audio(sub, &line).await,
            DetectiveAsciiCmd::Preset(sub) => self.dispatch_preset(sub, &line).await,
            DetectiveAsciiCmd::RejectedStub => {
                Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS))
            }
            DetectiveAsciiCmd::Shaping(sub) => self.dispatch_shaping(sub, &line).await,
            DetectiveAsciiCmd::Stab(sub) => self.dispatch_stab(sub, &line).await,
            DetectiveAsciiCmd::System(sub) => self.dispatch_system(sub, &line).await,
            DetectiveAsciiCmd::Window(sub) => self.dispatch_window(sub, &line).await,
        };
        flatten_exit(result)
    }

    async fn dispatch_cooler(
        &self,
        cmd: CoolerCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_cooler_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_cooler_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_cooler_query(query, line).await,
        }
    }

    async fn dispatch_cooler_action(
        &self,
        cmd: CoolerAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            CoolerAction::DisableCooler => {
                zero_args(line)?;
                self.cooler().disable().await?;
                Ok(AsciiResponse::ok(None))
            }
            CoolerAction::EnableCooler => {
                zero_args(line)?;
                self.cooler().enable().await?;
                Ok(AsciiResponse::ok(None))
            }
            CoolerAction::SetSetpointCooler => {
                let kelvin = parse_u32_arg(one_arg(line)?)?;
                self.cooler().set_setpoint(kelvin).await?;
                Ok(AsciiResponse::ok(None))
            }
            CoolerAction::SetVoltageCooler => {
                let volts = parse_f64_arg(one_arg(line)?)?;
                let outcome = self.cooler().set_drive_voltage(volts).await?;
                Ok(ok_maybe_rounded(outcome.is_rounded()))
            }
            CoolerAction::ShowBatteryLife => {
                zero_args(line)?;
                let pct = self.cooler().battery_life().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(pct)))))
            }
            CoolerAction::ShowCooler => {
                zero_args(line)?;
                let enabled = self.cooler().is_enabled().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            CoolerAction::ShowDetectorTemperature => {
                zero_args(line)?;
                let temp_k = self.cooler().detector_temperature_k().await?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "DET_TEMP",
                    f64::from(temp_k),
                ))))
            }
            CoolerAction::ShowDose => {
                zero_args(line)?;
                let dose = self.cooler().dose_rate().await?;
                Ok(AsciiResponse::ok(Some(format_float(
                    "DOSE",
                    f64::from(dose),
                ))))
            }
            CoolerAction::ShowNeutronCount => {
                zero_args(line)?;
                let count = self.cooler().neutron_count().await?;
                Ok(AsciiResponse::ok(Some(format_g(count))))
            }
        }
    }

    async fn dispatch_cooler_query(
        &self,
        cmd: CoolerQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            CoolerQuery::ShowCoolerStatus => {
                zero_args(line)?;
                let status = self.cooler().status().await?;
                Ok(AsciiResponse::ok(Some(format_f(
                    &format_cooler_telemetry_fields(&status),
                ))))
            }
            CoolerQuery::ShowCrm => {
                let idx = optional_u32_arg(line, 0)?;
                let val = self.cooler().count_rate_meter(idx).await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "CRM",
                    bits_u32_to_i32(val),
                ))))
            }
            CoolerQuery::ShowGps => {
                let idx = optional_u32_arg(line, 0)?;
                let text = self.cooler().gps_raw(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&text))))
            }
            CoolerQuery::ShowHprds => {
                let idx = optional_u32_arg(line, 0)?;
                let text = self.cooler().hprds_text(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&text))))
            }
            CoolerQuery::ShowHprdsBinary => {
                let idx = optional_u32_arg(line, 0)?;
                let hprds = self.cooler().hprds_at(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&format_hprds_fields(
                    &hprds,
                )))))
            }
            CoolerQuery::ShowStatusCooler => {
                zero_args(line)?;
                let text = self.cooler().status_text().await?;
                Ok(AsciiResponse::ok(Some(format_f(&text))))
            }
            CoolerQuery::ShowVmon => {
                let idx = optional_u32_arg(line, 0)?;
                let text = self.cooler().vmon_text(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&text))))
            }
            CoolerQuery::ShowVmon3 => {
                zero_args(line)?;
                let vmon3 = self.cooler().vmon3().await?;
                Ok(AsciiResponse::ok(Some(format_f(&format_vmon3_fields(
                    &vmon3,
                )))))
            }
            CoolerQuery::ShowVmonBinary => {
                let kind = optional_u32_arg(line, 9)?;
                match kind {
                    3 => {
                        let vmon3 = self.cooler().vmon3().await?;
                        Ok(AsciiResponse::ok(Some(format_f(&format_vmon3_fields(
                            &vmon3,
                        )))))
                    }
                    9 => {
                        let status = self.cooler().status().await?;
                        Ok(AsciiResponse::ok(Some(format_f(
                            &format_cooler_telemetry_fields(&status),
                        ))))
                    }
                    10 => {
                        let status = self.cooler().status().await?;
                        Ok(AsciiResponse::ok(Some(format_f(
                            &format_cooler_config_fields(&status),
                        ))))
                    }
                    _ => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG)),
                }
            }
        }
    }

    async fn dispatch_gate_verify(
        &self,
        cmd: GateVerifyCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            GateVerifyCmd::ListBlrestore => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some("BLRE 10.0 100.0 10 100".to_owned())))
            }
            GateVerifyCmd::ListCorrectionFlattop => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(
                    "CORR_FLAT -1.0 0.9921875 0 255".to_owned(),
                )))
            }
            GateVerifyCmd::ListGainCoarse => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some("1 2 4 8 16 32".to_owned())))
            }
            GateVerifyCmd::ListGainConversion => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(
                    "512 1024 2048 4096 8192 16384".to_owned(),
                )))
            }
            GateVerifyCmd::ListGainFine => {
                zero_args(line)?;
                let fine_gain_min_raw = { self.inner.lock().await.fine_gain_min_raw };
                let min_g = protocol::decode_fine_gain(fine_gain_min_raw);
                let max_g = protocol::decode_fine_gain(protocol::FINE_GAIN_MAX_RAW);
                Ok(AsciiResponse::ok(Some(format!(
                    "GAIN_FINE {min_g:.6} {max_g:.6} {fine_gain_min_raw} {}",
                    protocol::FINE_GAIN_MAX_RAW
                ))))
            }
            GateVerifyCmd::ListGate => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some("0OFF 1COI 2ANT 3INH".to_owned())))
            }
            GateVerifyCmd::SetGate => {
                let idx = parse_u32_arg(one_arg(line)?)?;
                let mode = GateMode::from_mode_index(idx)?;
                self.gate().set_mode(mode).await?;
                Ok(AsciiResponse::ok(None))
            }
            GateVerifyCmd::SetGateAnticoincident => {
                zero_args(line)?;
                self.gate().set_mode(GateMode::Anticoincident).await?;
                Ok(AsciiResponse::ok(None))
            }
            GateVerifyCmd::SetGateCoincident => {
                zero_args(line)?;
                self.gate().set_mode(GateMode::Coincident).await?;
                Ok(AsciiResponse::ok(None))
            }
            GateVerifyCmd::SetGateInhibit => {
                zero_args(line)?;
                self.gate().set_mode(GateMode::Inhibit).await?;
                Ok(AsciiResponse::ok(None))
            }
            GateVerifyCmd::SetGateOff => {
                zero_args(line)?;
                self.gate().set_mode(GateMode::Off).await?;
                Ok(AsciiResponse::ok(None))
            }
            GateVerifyCmd::ShowGate => {
                zero_args(line)?;
                let mode = self.gate().mode().await?;
                Ok(AsciiResponse::ok(Some(format_f(mode.as_connections_str()))))
            }
            GateVerifyCmd::VerifyCorrectionFlattop => self.verify_correction_flattop(line),
            GateVerifyCmd::VerifyShapingFlattop => self.verify_shaping_flattop(line),
            GateVerifyCmd::VerifyShapingRisetime => self.verify_shaping_risetime(line).await,
        }
    }

    async fn dispatch_hv(
        &self,
        cmd: HvCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_hv_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_hv_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_hv_query(query, line).await,
        }
    }

    async fn dispatch_hv_action(
        &self,
        cmd: HvAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            HvAction::ClearHvHealth => {
                zero_args(line)?;
                self.hv().clear_health().await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::DisableHv => {
                zero_args(line)?;
                self.hv().disable().await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::EnableHv => {
                zero_args(line)?;
                self.hv().enable().await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::ListHv => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some("HV 0 5000 100".to_owned())))
            }
            HvAction::SetHv => {
                let volts = parse_u32_arg(one_arg(line)?)?;
                self.hv().set_target(volts).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::SetHvNegative => {
                zero_args(line)?;
                self.hv().set_polarity(Polarity::Negative).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::SetHvPositive => {
                zero_args(line)?;
                self.hv().set_polarity(Polarity::Positive).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::SetShutdownOrtec => {
                zero_args(line)?;
                self.hv().set_shutdown_mode(HvShutdownMode::Ortec).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::SetShutdownSmart => {
                zero_args(line)?;
                self.hv().set_shutdown_mode(HvShutdownMode::Smart).await?;
                Ok(AsciiResponse::ok(None))
            }
            HvAction::SetShutdownTtl => {
                zero_args(line)?;
                self.hv().set_shutdown_mode(HvShutdownMode::Ttl).await?;
                Ok(AsciiResponse::ok(None))
            }
        }
    }

    async fn dispatch_hv_query(
        &self,
        cmd: HvQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            HvQuery::Hv => self.query_hv_pair(line, opcodes::SHOW_HV).await,
            HvQuery::HvActual => self.query_hv_pair(line, opcodes::SHOW_HV_ACTUAL).await,
            HvQuery::HvHealth => {
                zero_args(line)?;
                let val = self.hv().health().await?;
                Ok(AsciiResponse::ok(Some(format_c(mask_u16(val)))))
            }
            HvQuery::HvLimit => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(
                    self.hv().limit(),
                )))))
            }
            HvQuery::HvPolarity => {
                zero_args(line)?;
                let pol = self.hv().polarity().await?;
                let label = match pol {
                    Polarity::Positive => "POS",
                    Polarity::Negative => "NEG",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
            HvQuery::HvTarget => self.query_hv_pair(line, opcodes::SHOW_HV_TARGET).await,
            HvQuery::Shutdown => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_f("0SMA"))))
            }
            HvQuery::ShutdownActual => {
                zero_args(line)?;
                let tripped = self.hv().overload().await?;
                Ok(AsciiResponse::ok(Some(format_bool(tripped))))
            }
        }
    }

    async fn dispatch_insight(
        &self,
        cmd: InsightCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_insight_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_insight_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_insight_query(query, line).await,
        }
    }

    async fn dispatch_insight_action(
        &self,
        cmd: InsightAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            InsightAction::ClearRoi => {
                let (start, width) = if let Some((start_arg, width_arg)) = zero_or_two_args(line)? {
                    (parse_u32_arg(start_arg)?, parse_u32_arg(width_arg)?)
                } else {
                    let inner = self.inner.lock().await;
                    (u32::from(inner.win_start), u32::from(inner.win_chans))
                };
                self.rois().clear(start, width).await?;
            }
            InsightAction::DisableThresholdAutomatic => {
                zero_args(line)?;
                self.insight().set_auto_threshold(false).await?;
            }
            InsightAction::EnableThresholdAutomatic => {
                zero_args(line)?;
                self.insight().set_auto_threshold(true).await?;
            }
            InsightAction::Sample => {
                zero_args(line)?;
                self.insight().trigger_sample().await?;
            }
            InsightAction::SetDelaySample => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.insight().set_delay(val).await?;
            }
            InsightAction::SetLengthSample => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.insight().set_length(val).await?;
            }
            InsightAction::SetRoi => {
                let (start_arg, width_arg) = two_args(line)?;
                let start = parse_u32_arg(start_arg)?;
                let width = parse_u32_arg(width_arg)?;
                self.rois().set(start, width).await?;
            }
            InsightAction::SetRoiSample => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.insight().set_roi(val).await?;
            }
            InsightAction::SetThresholdNegative => {
                let val = parse_i32_arg(one_arg(line)?)?;
                self.insight().set_negative_threshold(val).await?;
            }
            InsightAction::SetThresholdPositive => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.insight().set_positive_threshold(val).await?;
            }
            InsightAction::SetTriggerSample => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                let mode = parse_sample_trigger_arg(raw)?;
                self.insight().set_trigger_mode(mode).await?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_insight_query(
        &self,
        cmd: InsightQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        match cmd {
            InsightQuery::DelaySample => {
                let val = self.insight().delay().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(val)))))
            }
            InsightQuery::LengthSample => {
                let val = self.insight().length().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(val)))))
            }
            InsightQuery::NextRoi => {
                let (start, width) = self.rois().show_next().await?;
                Ok(AsciiResponse::ok(Some(format_d(
                    saturating_u16(start),
                    saturating_u16(width),
                ))))
            }
            InsightQuery::Roi => {
                let (start, width) = self.rois().show().await?;
                Ok(AsciiResponse::ok(Some(format_d(
                    saturating_u16(start),
                    saturating_u16(width),
                ))))
            }
            InsightQuery::RoiSample => {
                let val = self.insight().roi().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(val)))))
            }
            InsightQuery::ThresholdAutomatic => {
                let auto = self.insight().auto_threshold().await?;
                Ok(AsciiResponse::ok(Some(format_bool(auto))))
            }
            InsightQuery::ThresholdNegative => {
                let val = self.insight().negative_threshold().await?;
                Ok(AsciiResponse::ok(Some(format_long("THR_NEG", val))))
            }
            InsightQuery::ThresholdPositive => {
                let val = self.insight().positive_threshold().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "THR_POS",
                    bits_u32_to_i32(val),
                ))))
            }
            InsightQuery::TriggerSample => {
                let mode = self.insight().trigger_mode().await?;
                let label = match mode {
                    SampleTriggerMode::Lld => "0LLD",
                    SampleTriggerMode::PeakDetect => "1PKD",
                    SampleTriggerMode::Random => "2RANDOM",
                    SampleTriggerMode::Gate => "3GATE",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
        }
    }

    async fn dispatch_nuclide_audio(
        &self,
        cmd: NuclideAudioCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_nuclide_audio_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_nuclide_audio_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_nuclide_audio_query(query, line).await,
        }
    }

    async fn dispatch_nuclide_audio_action(
        &self,
        cmd: NuclideAudioAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            NuclideAudioAction::SetCalibrationInterval => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                self.nuclide()
                    .set_calibration_interval(parse_calibration_interval_arg(raw)?)
                    .await?;
            }
            NuclideAudioAction::SetClickerSensitivity => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                self.audio()
                    .set_clicker_sensitivity(parse_clicker_sensitivity_arg(raw)?)
                    .await?;
            }
            NuclideAudioAction::SetVolumeHeadphone => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                self.audio()
                    .set_headphone_volume(parse_audio_volume_arg(raw)?)
                    .await?;
            }
            NuclideAudioAction::SetVolumeSpeaker => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                self.audio()
                    .set_speaker_volume(parse_audio_volume_arg(raw)?)
                    .await?;
            }
            NuclideAudioAction::ClearNuclideAll => {
                zero_args(line)?;
                self.nuclide().clear_nuclides().await?;
            }
            NuclideAudioAction::DisableCalibrationAuto => {
                zero_args(line)?;
                self.nuclide().disable_auto_calibration().await?;
            }
            NuclideAudioAction::DisableClicker => {
                zero_args(line)?;
                self.audio().set_clicker_enabled(false).await?;
            }
            NuclideAudioAction::DisableNuclide => {
                zero_args(line)?;
                self.nuclide().set_mode(0).await?;
            }
            NuclideAudioAction::DoId => {
                zero_args(line)?;
                self.nuclide().identify().await?;
            }
            NuclideAudioAction::EnableCalibrationAuto => {
                zero_args(line)?;
                self.nuclide().enable_auto_calibration().await?;
            }
            NuclideAudioAction::EnableClicker => {
                zero_args(line)?;
                self.audio().set_clicker_enabled(true).await?;
            }
            NuclideAudioAction::EnableNuclide => {
                zero_args(line)?;
                self.nuclide().set_mode(1).await?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_nuclide_audio_query(
        &self,
        cmd: NuclideAudioQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            NuclideAudioQuery::CalibrationAuto => {
                zero_args(line)?;
                let enabled = self.nuclide().auto_calibration().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            NuclideAudioQuery::CalibrationInterval => {
                zero_args(line)?;
                let interval = self.nuclide().calibration_interval().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(
                    interval.to_wire(),
                )))))
            }
            NuclideAudioQuery::Clicker => {
                zero_args(line)?;
                let enabled = self.audio().clicker_enabled().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            NuclideAudioQuery::ClickerSensitivity => {
                zero_args(line)?;
                let sens = self.audio().clicker_sensitivity().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "CLICK_SENS",
                    bits_u32_to_i32(sens.to_wire()),
                ))))
            }
            NuclideAudioQuery::Isotope => {
                let idx = parse_u32_arg(one_arg(line)?)?;
                let name = self.nuclide().isotope(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&name))))
            }
            NuclideAudioQuery::IsotopeCount => {
                zero_args(line)?;
                let count = self.nuclide().isotope_count().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(count)))))
            }
            NuclideAudioQuery::Nuclide => {
                zero_args(line)?;
                let mode = self.nuclide().mode().await?;
                Ok(AsciiResponse::ok(Some(format_bool(mode != 0))))
            }
            NuclideAudioQuery::Report => {
                let idx = optional_u32_arg(line, 0)?;
                let text = self.nuclide().report_line(idx).await?;
                Ok(AsciiResponse::ok(Some(format_f(&text))))
            }
            NuclideAudioQuery::ReportLines => {
                let idx = optional_u32_arg(line, 0)?;
                let count = self.nuclide().report_line_count(idx).await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(count)))))
            }
            NuclideAudioQuery::VolumeHeadphone => {
                zero_args(line)?;
                let vol = self.audio().headphone_volume().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "HEAD_VOL",
                    bits_u32_to_i32(vol.to_wire()),
                ))))
            }
            NuclideAudioQuery::VolumeSpeaker => {
                zero_args(line)?;
                let vol = self.audio().speaker_volume().await?;
                Ok(AsciiResponse::ok(Some(format_long(
                    "SPEAKER_VOL",
                    bits_u32_to_i32(vol.to_wire()),
                ))))
            }
        }
    }

    async fn dispatch_preset(
        &self,
        cmd: PresetCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            PresetCmd::DisableOverflowPreset => {
                zero_args(line)?;
                self.presets().set_overflow(false).await?;
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::EnableOverflowPreset => {
                zero_args(line)?;
                self.presets().set_overflow(true).await?;
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::SetIntegralPreset => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.presets().set_integral(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::SetLivePreset => {
                let ticks = parse_u32_arg(one_arg(line)?)?;
                let mut inner = self.inner.lock().await;
                protocol::set_u32(
                    &mut inner.transport,
                    opcodes::SET_LIVE_PRESET,
                    ticks,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::SetPeakPreset => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.presets().set_peak(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::SetTruePreset => {
                let ticks = parse_u32_arg(one_arg(line)?)?;
                let mut inner = self.inner.lock().await;
                protocol::set_u32(
                    &mut inner.transport,
                    opcodes::SET_TRUE_PRESET,
                    ticks,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            PresetCmd::ShowIntegralPreset => {
                zero_args(line)?;
                let val = self.presets().integral().await?;
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            PresetCmd::ShowLivePreset => self.query_g_u32(line, opcodes::SHOW_LIVE_PRESET).await,
            PresetCmd::ShowLiveRemaining => {
                self.query_g_u32(line, opcodes::SHOW_LIVE_REMAINING).await
            }
            PresetCmd::ShowOverflowPreset => {
                zero_args(line)?;
                let enabled = self.presets().overflow().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            PresetCmd::ShowPeakPreset => {
                zero_args(line)?;
                let val = self.presets().peak().await?;
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            PresetCmd::ShowTruePreset => self.query_g_u32(line, opcodes::SHOW_TRUE_PRESET).await,
            PresetCmd::ShowTrueRemaining => {
                self.query_g_u32(line, opcodes::SHOW_TRUE_REMAINING).await
            }
        }
    }

    async fn dispatch_shaping(
        &self,
        cmd: ShapingCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_shaping_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_shaping_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_shaping_query(query, line).await,
        }
    }

    async fn dispatch_shaping_action(
        &self,
        cmd: ShapingAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            ShapingAction::DisableBlrestoreAuto => {
                zero_args(line)?;
                self.amp().set_auto_bl_restore(false).await?;
            }
            ShapingAction::DisableLfr => {
                zero_args(line)?;
                self.amp().set_lfr(false).await?;
            }
            ShapingAction::EnableBlrestoreAuto => {
                zero_args(line)?;
                self.amp().set_auto_bl_restore(true).await?;
            }
            ShapingAction::EnableLfr => {
                zero_args(line)?;
                self.amp().set_lfr(true).await?;
            }
            ShapingAction::SetInputNegative => {
                zero_args(line)?;
                self.amp().set_input_polarity(Polarity::Negative).await?;
            }
            ShapingAction::SetInputPositive => {
                zero_args(line)?;
                self.amp().set_input_polarity(Polarity::Positive).await?;
            }
            ShapingAction::SetShapingCusp => {
                zero_or_one_arg(line)?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_shaping_float_set(
        &self,
        cmd: ShapingFloatSet,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        let value = parse_f64_arg(one_arg(line)?)?;
        let outcome = match cmd {
            ShapingFloatSet::Blrestore => self.amp().set_bl_restore(value).await?,
            ShapingFloatSet::CorrectionAll => self.shaping().set_all_correction(value).await?,
            ShapingFloatSet::CorrectionFlattop => {
                self.shaping().set_flat_top_correction(value).await?
            }
            ShapingFloatSet::DelayCollection => self.shaping().set_collection_delay(value).await?,
            ShapingFloatSet::ShapingFlattop => self.shaping().set_flat_top_us(value).await?,
            ShapingFloatSet::ShapingRisetime => self.shaping().set_rise_time_us(value).await?,
        };
        Ok(ok_maybe_rounded(outcome.is_rounded()))
    }

    async fn dispatch_shaping_query(
        &self,
        cmd: ShapingQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            ShapingQuery::FloatSet(float_cmd) => {
                self.dispatch_shaping_float_set(float_cmd, line).await
            }
            ShapingQuery::ListShapingFlattop => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some("SHAP_FLAT 0.3 2.4 3 24".to_owned())))
            }
            ShapingQuery::ListShapingRisetime => {
                zero_args(line)?;
                let min_us = self.shaping().rise_time_min_us().await?;
                let line_str = if min_us >= 3.2_f64 {
                    "SHAP_RISE 3.2 23.0 16 115"
                } else {
                    "SHAP_RISE 0.8 23.0 4 115"
                };
                Ok(AsciiResponse::ok(Some(line_str.to_owned())))
            }
            ShapingQuery::ShowBlrestore => {
                zero_args(line)?;
                let tc = self.amp().bl_restore().await?;
                Ok(AsciiResponse::ok(Some(format_float("BLRE", tc))))
            }
            ShapingQuery::ShowBlrestoreAuto => {
                zero_args(line)?;
                let enabled = self.amp().auto_bl_restore().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            ShapingQuery::ShowCorrectionFlattop => {
                zero_args(line)?;
                let corr = self.shaping().flat_top_correction().await?;
                Ok(AsciiResponse::ok(Some(format_float("CORR_FLAT", corr))))
            }
            ShapingQuery::ShowDelayCollection => {
                zero_args(line)?;
                let us = self.shaping().collection_delay().await?;
                Ok(AsciiResponse::ok(Some(format_float("DELAY_COLL", us))))
            }
            ShapingQuery::ShowInputPolarity => {
                zero_args(line)?;
                let pol = self.amp().input_polarity().await?;
                let label = match pol {
                    Polarity::Positive => "POS",
                    Polarity::Negative => "NEG",
                };
                Ok(AsciiResponse::ok(Some(format_f(label))))
            }
            ShapingQuery::ShowLfr => {
                zero_args(line)?;
                let enabled = self.amp().lfr().await?;
                Ok(AsciiResponse::ok(Some(format_bool(enabled))))
            }
            ShapingQuery::ShowShapingCusp => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_CUSP", 1.0))))
            }
            ShapingQuery::ShowShapingFlattop => {
                zero_args(line)?;
                let us = self.shaping().flat_top_us().await?;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_FLAT", us))))
            }
            ShapingQuery::ShowShapingRisetime => {
                zero_args(line)?;
                let us = self.shaping().rise_time_us().await?;
                Ok(AsciiResponse::ok(Some(format_float("SHAP_RISE", us))))
            }
        }
    }

    async fn dispatch_stab(
        &self,
        cmd: StabCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match split_stab_cmd(cmd) {
            CmdSplit::First(action) => self.dispatch_stab_action(action, line).await,
            CmdSplit::Second(query) => self.dispatch_stab_query(query, line).await,
        }
    }

    async fn dispatch_stab_action(
        &self,
        cmd: StabAction,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            StabAction::DisableGainStabilizer => {
                zero_args(line)?;
                self.stabilizer().disable_gain().await?;
            }
            StabAction::DisableZeroStabilizer => {
                zero_args(line)?;
                self.stabilizer().disable_zero().await?;
            }
            StabAction::EnableGainStabilizer => {
                zero_args(line)?;
                self.stabilizer().enable_gain().await?;
            }
            StabAction::EnableZeroStabilizer => {
                zero_args(line)?;
                self.stabilizer().enable_zero().await?;
            }
            StabAction::InitGainStabilizer => {
                zero_args(line)?;
                self.stabilizer().init_gain().await?;
            }
            StabAction::InitZeroStabilizer => {
                zero_args(line)?;
                self.stabilizer().init_zero().await?;
            }
            StabAction::SetGainAdjustment => {
                let adj = parse_i32_arg(one_arg(line)?)?;
                self.stabilizer().set_gain_adjustment(adj).await?;
            }
            StabAction::SetPeakAlignment => {
                let raw = parse_u32_arg(one_arg(line)?)?;
                self.stabilizer()
                    .set_peak_alignment(PeakAlignmentMode::from_wire(raw))
                    .await?;
            }
            StabAction::SetWindowGain => {
                let (center_arg, width_arg) = two_args(line)?;
                let center = parse_u16_arg(center_arg)?;
                let width = parse_u16_arg(width_arg)?;
                self.stabilizer().set_gain_window(center, width).await?;
            }
            StabAction::SetWindowZero => {
                let (center_arg, width_arg) = two_args(line)?;
                let center = parse_u16_arg(center_arg)?;
                let width = parse_u16_arg(width_arg)?;
                self.stabilizer().set_zero_window(center, width).await?;
            }
            StabAction::SetZeroAdjustment => {
                let adj = parse_i32_arg(one_arg(line)?)?;
                self.stabilizer().set_zero_adjustment(adj).await?;
            }
        }
        Ok(AsciiResponse::ok(None))
    }

    async fn dispatch_stab_query(
        &self,
        cmd: StabQuery,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            StabQuery::GainAdjustment => {
                zero_args(line)?;
                let adj = self.stabilizer().gain_adjustment().await?;
                Ok(AsciiResponse::ok(Some(format_long("GAIN_ADJ", adj))))
            }
            StabQuery::GainChannel => self.query_c_u32(line, opcodes::SHOW_GAIN_CHANNEL).await,
            StabQuery::GainStabilizer => {
                self.query_bool_u32(line, opcodes::SHOW_GAIN_STABILIZATION)
                    .await
            }
            StabQuery::GainWidth => self.query_c_u32(line, opcodes::SHOW_GAIN_WIDTH).await,
            StabQuery::PeakAlignment => {
                zero_args(line)?;
                let (mode, val) = self.stabilizer().peak_alignment().await?;
                let label = match mode {
                    PeakAlignmentMode::Auto => "PEAK_ALIGN_AUTO",
                    PeakAlignmentMode::Manual => "PEAK_ALIGN_MAN",
                };
                Ok(AsciiResponse::ok(Some(format_long(
                    label,
                    bits_u32_to_i32(val),
                ))))
            }
            StabQuery::WindowGain => {
                self.query_d_pair(line, opcodes::SHOW_GAIN_CHANNEL, opcodes::SHOW_GAIN_WIDTH)
                    .await
            }
            StabQuery::WindowZero => {
                self.query_d_pair(line, opcodes::SHOW_ZERO_CHANNEL, opcodes::SHOW_ZERO_WIDTH)
                    .await
            }
            StabQuery::ZeroAdjustment => {
                zero_args(line)?;
                let adj = self.stabilizer().zero_adjustment().await?;
                Ok(AsciiResponse::ok(Some(format_long("ZERO_ADJ", adj))))
            }
            StabQuery::ZeroChannel => self.query_c_u32(line, opcodes::SHOW_ZERO_CHANNEL).await,
            StabQuery::ZeroStabilizer => {
                self.query_bool_u32(line, opcodes::SHOW_ZERO_STABILIZATION)
                    .await
            }
            StabQuery::ZeroWidth => self.query_c_u32(line, opcodes::SHOW_ZERO_WIDTH).await,
        }
    }

    async fn dispatch_system(
        &self,
        cmd: SystemCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            SystemCmd::SetDataApplication => {
                let (key_arg, val_arg) = two_args(line)?;
                self.system()
                    .set_app_data(&key_arg.text, &val_arg.text)
                    .await?;
                Ok(AsciiResponse::ok(None))
            }
            SystemCmd::SetDate => {
                let (day_arg, month_arg, year_arg) = three_args(line)?;
                let day = parse_u32_arg(day_arg)?;
                let month = parse_u32_arg(month_arg)?;
                let year = parse_u32_arg(year_arg)?;
                if !(1..=31).contains(&day) || !(1..=12).contains(&month) {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                let year_2digit = if year <= 99 {
                    year
                } else if (2000..=2099).contains(&year) {
                    year.saturating_sub(2000)
                } else {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                };
                let mut inner = self.inner.lock().await;
                protocol::set_u32x3(
                    &mut inner.transport,
                    opcodes::SET_DATE,
                    day,
                    month,
                    year_2digit,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            SystemCmd::SetTime => {
                let (hour_arg, minute_arg, second_arg) = three_args(line)?;
                let hour = parse_u32_arg(hour_arg)?;
                let minute = parse_u32_arg(minute_arg)?;
                let second = parse_u32_arg(second_arg)?;
                if hour > 23 || minute > 59 || second > 59 {
                    return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                }
                let mut inner = self.inner.lock().await;
                protocol::set_u32x3(
                    &mut inner.transport,
                    opcodes::SET_TIME,
                    hour,
                    minute,
                    second,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                drop(inner);
                Ok(AsciiResponse::ok(None))
            }
            SystemCmd::ShowDataApplication => {
                let key_arg = one_arg(line)?;
                let val = self.system().app_data(&key_arg.text).await?;
                Ok(AsciiResponse::ok(Some(format_f(&val))))
            }
            SystemCmd::ShowDate => self.query_n_triple(line, opcodes::SHOW_DATE).await,
            SystemCmd::ShowFeatures => {
                zero_args(line)?;
                let mask = self.system().features_mask().await?;
                Ok(AsciiResponse::ok(Some(format_ulong4("FEATURES", mask))))
            }
            SystemCmd::ShowSnum => {
                zero_args(line)?;
                let serial = self.system().serial().await?;
                Ok(AsciiResponse::ok(Some(format_f(&serial))))
            }
            SystemCmd::ShowSpectrumCount => {
                zero_args(line)?;
                let count = self.system().stored_spectrum_count().await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(count)))))
            }
            SystemCmd::ShowTime => self.query_n_triple(line, opcodes::SHOW_TIME).await,
            SystemCmd::ShowVersion => {
                zero_args(line)?;
                let ver = self.system().version().await?;
                Ok(AsciiResponse::ok(Some(format_f(&ver))))
            }
            SystemCmd::ShowVersionLogic => {
                zero_args(line)?;
                let ver = self.system().logic_version().await?;
                Ok(AsciiResponse::ok(Some(format_f(&ver))))
            }
        }
    }

    async fn dispatch_window(
        &self,
        cmd: WindowCmd,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        match cmd {
            WindowCmd::SetPresetsList => {
                let val = parse_u32_arg(one_arg(line)?)?;
                self.list_mode().set_preset(val).await?;
                Ok(AsciiResponse::ok(None))
            }
            WindowCmd::SetView => {
                let idx = parse_u32_arg(one_arg(line)?)?;
                let view = match idx {
                    0 => PhaView::View0,
                    1 => PhaView::View1,
                    _ => {
                        return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
                    }
                };
                self.acquisition().set_view(view).await?;
                Ok(AsciiResponse::ok(None))
            }
            WindowCmd::SetWindow => self.set_window(line).await,
            WindowCmd::ShowConfiguration => {
                let idx = optional_u32_arg(line, 0)?;
                let text = self.system().configuration(idx).await?;
                Ok(AsciiResponse::ok(Some(format_j(&text))))
            }
            WindowCmd::ShowConfigurationMask => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_ulong2(
                    "CONF_MASK",
                    0x7FFF_FFFF,
                    0x8000_0000,
                ))))
            }
            WindowCmd::ShowDevice | WindowCmd::ShowSegment => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_a(1))))
            }
            WindowCmd::ShowIntegral => {
                let (start, count) = self.resolve_window_args(line).await?;
                let val = self.acquisition().integral(start, count).await?;
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            WindowCmd::ShowPeak => {
                let (start, count) = self.resolve_window_args(line).await?;
                let val = self.acquisition().peak(start, count).await?;
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            WindowCmd::ShowPeakChannel => {
                let (start, count) = self.resolve_window_args(line).await?;
                let ch = self.acquisition().peak_channel(start, count).await?;
                Ok(AsciiResponse::ok(Some(format_c(saturating_u16(ch)))))
            }
            WindowCmd::ShowPresetsList => {
                zero_args(line)?;
                let val = self.list_mode().preset().await?;
                Ok(AsciiResponse::ok(Some(format_g(val))))
            }
            WindowCmd::ShowRadix => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_f("BIN"))))
            }
            WindowCmd::ShowRemote => {
                zero_args(line)?;
                Ok(AsciiResponse::ok(Some(format_bool(false))))
            }
            WindowCmd::ShowView => {
                zero_args(line)?;
                let idx = match self.acquisition().view().await {
                    PhaView::View0 => 0,
                    PhaView::View1 => 1,
                };
                Ok(AsciiResponse::ok(Some(format_c(idx))))
            }
            WindowCmd::ShowWindow => {
                zero_args(line)?;
                let (start, chans) = {
                    let inner = self.inner.lock().await;
                    (inner.win_start, inner.win_chans)
                };
                Ok(AsciiResponse::ok(Some(format_d(start, chans))))
            }
        }
    }

    async fn query_bool_u32(
        &self,
        line: &ParsedLine,
        opcode: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let raw = {
            let mut inner = self.inner.lock().await;
            protocol::query_u32(&mut inner.transport, opcode, retry).await?
        };
        Ok(AsciiResponse::ok(Some(format_bool(raw != 0))))
    }

    async fn query_c_u32(
        &self,
        line: &ParsedLine,
        opcode: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let val = {
            let mut inner = self.inner.lock().await;
            protocol::query_u32(&mut inner.transport, opcode, retry).await?
        };
        Ok(AsciiResponse::ok(Some(format_c(saturating_u16(val)))))
    }

    async fn query_d_pair(
        &self,
        line: &ParsedLine,
        first_op: u16,
        second_op: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let (first, second) = {
            let mut inner = self.inner.lock().await;
            let first = protocol::query_u32(&mut inner.transport, first_op, retry).await?;
            let second = protocol::query_u32(&mut inner.transport, second_op, retry).await?;
            drop(inner);
            (first, second)
        };
        Ok(AsciiResponse::ok(Some(format_d(
            saturating_u16(first),
            saturating_u16(second),
        ))))
    }

    async fn query_g_u32(
        &self,
        line: &ParsedLine,
        opcode: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let ticks = {
            let mut inner = self.inner.lock().await;
            protocol::query_u32(&mut inner.transport, opcode, retry).await?
        };
        Ok(AsciiResponse::ok(Some(format_g(ticks))))
    }

    async fn query_hv_pair(
        &self,
        line: &ParsedLine,
        opcode: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let (volts, stat) = {
            let mut inner = self.inner.lock().await;
            protocol::query_u32x2(&mut inner.transport, opcode, retry).await?
        };
        Ok(AsciiResponse::ok(Some(format_d(
            mask_u16(volts),
            mask_u16(stat),
        ))))
    }

    async fn query_n_triple(
        &self,
        line: &ParsedLine,
        opcode: u16,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        zero_args(line)?;
        let retry = self.idempotent_retry();
        let [first, second, third] = {
            let mut inner = self.inner.lock().await;
            protocol::query_u32x3(&mut inner.transport, opcode, retry).await?
        };
        Ok(AsciiResponse::ok(Some(format_n(
            mask_u8(first),
            mask_u8(second),
            mask_u8(third),
        ))))
    }

    async fn resolve_window_args(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<(u32, u32), DispatchExit> {
        if let Some((start_arg, count_arg)) = zero_or_two_args(line)? {
            let start = parse_u32_arg(start_arg).map_err(|_resp| {
                DetectiveXError::invalid_parameter("start", "invalid unsigned integer argument")
            })?;
            let count = parse_u32_arg(count_arg).map_err(|_resp| {
                DetectiveXError::invalid_parameter("count", "invalid unsigned integer argument")
            })?;
            Ok((start, count))
        } else {
            let retry = self.idempotent_retry();
            let mut inner = self.inner.lock().await;
            let conv = inner.ensure_conversion_gain(retry).await?;
            let start = u32::from(inner.win_start);
            let chans = if inner.win_chans > 0 {
                u32::from(inner.win_chans)
            } else {
                conv
            };
            Ok((start, chans))
        }
    }

    /// Executes a CONNECTIONS-32 ASCII command against this USB `Detective-X` or
    /// `Detective`-family client.
    ///
    /// Commands are matched case-insensitively with whitespace trimming, optional trailing
    /// `\r`/`\n`, optional trailing 8-bit ORTEC checksums, and unambiguous ORTEC per-token
    /// prefix abbreviations.
    ///
    /// Protocol-level rejections (syntax/unrecognized `%129001082`, bad checksum `%130128084`,
    /// oversized record `%130129085`, unsupported on variant `%131128085`, invalid argument or
    /// range `%131129086`, wrong argument count or rejected stub `%131133081`, device busy
    /// `%131135083`, device `CommandRejected`), as well as non-fatal step-quantization warnings
    /// (`%000064079`), return `Ok(AsciiResponse)`. Only genuine USB transport, I/O, timeout, or
    /// malformed wire protocol errors propagate as `Err(DetectiveXError)`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Io`], [`DetectiveXError::Usb`], [`DetectiveXError::Timeout`],
    /// or [`DetectiveXError::Protocol`] on genuine transport or wire framing failure.
    pub async fn send_ascii(&self, cmd: &str) -> Result<AsciiResponse> {
        self.dispatch_ascii(cmd).await.or_else(map_client_err)
    }

    async fn set_window(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        let Some((start_arg, chans_arg)) = zero_or_two_args(line)? else {
            let retry = self.idempotent_retry();
            let mut inner = self.inner.lock().await;
            let conv =
                protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_CONVERSION, retry)
                    .await?;
            if conv > 0 {
                inner.conversion_gain = conv;
                inner.conversion_gain_known = true;
                inner.win_chans = saturating_u16(conv);
            }
            inner.win_start = 0;
            inner.win_explicit = false;
            drop(inner);
            return Ok(AsciiResponse::ok(None));
        };
        let start = parse_u16_arg(start_arg)?;
        let chans = parse_u16_arg(chans_arg)?;
        if usize::from(start).saturating_add(usize::from(chans)) > MAX_TOTAL_PHA_CHANNELS {
            return Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
        }
        let mut inner = self.inner.lock().await;
        inner.win_start = start;
        inner.win_chans = chans;
        inner.win_explicit = true;
        drop(inner);
        Ok(AsciiResponse::ok(None))
    }

    fn verify_correction_flattop(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        let _ = self;
        let (val, delta) = parse_verify_args(line)?;
        let stepped = f64::mul_add(f64::from(delta), 1.0_f64 / 128.0_f64, val)
            .clamp(-1.0_f64, 127.0_f64 / 128.0_f64);
        let (_, outcome) = protocol::encode_flattop_correction(stepped)?;
        Ok(AsciiResponse::ok(Some(format_float(
            "CORR_FLAT",
            outcome.applied,
        ))))
    }

    fn verify_shaping_flattop(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        let _ = self;
        let (val, delta) = parse_verify_args(line)?;
        let stepped = f64::mul_add(f64::from(delta), 0.1_f64, val).clamp(0.3_f64, 2.4_f64);
        let (_, outcome) = protocol::encode_shaping_flattop_us(stepped)?;
        Ok(AsciiResponse::ok(Some(format_float(
            "SHAP_FLAT",
            outcome.applied,
        ))))
    }

    async fn verify_shaping_risetime(
        &self,
        line: &ParsedLine,
    ) -> std::result::Result<AsciiResponse, DispatchExit> {
        let (val, delta) = parse_verify_args(line)?;
        let min_us = self.shaping().rise_time_min_us().await?;
        let stepped = f64::mul_add(f64::from(delta), 0.2_f64, val).clamp(min_us, 23.0_f64);
        let variant = self.variant();
        let ver = { self.inner.lock().await.firmware_version.clone() };
        let (_, outcome) = protocol::encode_shaping_risetime_us(stepped, variant, ver.as_deref())?;
        Ok(AsciiResponse::ok(Some(format_float(
            "SHAP_RISE",
            outcome.applied,
        ))))
    }
}

/// Formats an [`HprdsStatus`] into the 13-field comma-separated CONNECTIONS-32 string
/// (`" {},{},{},{},{},{}, {:.2},{},{},{},{},{},{}"`):
/// `truetime` (1), `livetime` (2), `gm` (3), `neutrons` (4), `GainAdj` (5), `crm` (6),
/// `Dose` (7), `gammas` (8), `SequenceNumber` (9), `gm2` (10), `ExtCnts` (11),
/// `ExtCnts2` (12), `ExternalInputs` (13).
pub(crate) fn format_hprds_fields(hprds: &HprdsStatus) -> String {
    format!(
        " {},{},{},{},{},{}, {:.2},{},{},{},{},{},{}",
        hprds.true_time_ticks,
        hprds.live_time_ticks,
        hprds.gm,
        hprds.neutrons,
        hprds.gain_adj,
        hprds.crm,
        hprds.dose,
        hprds.gammas,
        hprds.sequence_number,
        hprds.gm2,
        hprds.ext_cnts,
        hprds.ext_cnts2,
        hprds.external_inputs,
    )
}

const fn bits_u32_to_i32(val: u32) -> i32 {
    i32::from_be_bytes(val.to_be_bytes())
}

fn flatten_exit(res: std::result::Result<AsciiResponse, DispatchExit>) -> Result<AsciiResponse> {
    match res {
        Ok(resp) | Err(DispatchExit::Ascii(resp)) => Ok(resp),
        Err(DispatchExit::Transport(err)) => Err(err),
    }
}

fn format_cooler_config_fields(cooler: &CoolerStatus) -> String {
    format!(
        "{} {} {} {} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {} {:.3} {:.3} {} {}",
        cooler.id,
        cooler.version,
        cooler.mode,
        cooler.control_sensor,
        cooler.power,
        cooler.user_max,
        cooler.user_min,
        cooler.bat_max,
        cooler.t_target,
        cooler.t_band,
        cooler.temp_kp,
        cooler.temp_ki,
        cooler.temp_kd,
        cooler.fan,
        cooler.r_target,
        cooler.reject_kp,
        cooler.r_latch,
        cooler.serial,
    )
}

fn format_cooler_telemetry_fields(cooler: &CoolerStatus) -> String {
    format!(
        "{} {} {} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {} {} {:.3} {} {} {}",
        u8::from(cooler.block_cooler_status),
        cooler.controller_type,
        cooler.cooler_faults,
        cooler.cold_tip_temp,
        cooler.detector_temp,
        cooler.controller_temp,
        cooler.elapsed_cooler_hours,
        cooler.cooler_power_voltage,
        cooler.cooler_drive_voltage,
        cooler.command_power,
        cooler.measured_power,
        cooler.frequency,
        cooler.va_rms,
        cooler.vb_rms,
        cooler.ia_rms,
        cooler.ib_rms,
        cooler.fan_drive,
        cooler.on_battery,
        cooler.cooler_set_point,
        u32::from_be_bytes(cooler.cooler_fan_speed.to_be_bytes()),
        cooler.ds_error_code,
        cooler.body_temp,
        u8::from(cooler.manual_cooler_drive_enabled),
        u8::from(cooler.cooler_enabled),
        cooler.user_mode,
    )
}

fn format_vmon3_fields(vmon3: &Vmon3Status) -> String {
    format!(
        "{} {:.2} {:.3} {} {} {} {} {} {} {} {:.3} {:.3} {:.3} {} {} {} {} {} {} {:.2} {:.2} {} {} {}",
        vmon3.batt_life,
        vmon3.dose,
        vmon3.cooler_drive_volts,
        vmon3.hv_actual_volts,
        vmon3.hv_target_volts,
        vmon3.hv_status,
        u8::from(vmon3.cooler_on),
        vmon3.p3r3_mv,
        vmon3.p12_mv,
        vmon3.n12_mv,
        vmon3.detector_temp,
        vmon3.cold_tip_temp,
        vmon3.body_temp,
        vmon3.ion_pump_v,
        vmon3.ion_pump_i,
        vmon3.gain_stab_adj,
        vmon3.battery_state,
        u8::from(vmon3.gain_stab_enabled),
        vmon3.neutron_status,
        vmon3.neutron_temperature,
        vmon3.neutron_bias,
        vmon3.fan_speed_rpm,
        vmon3.neutron_description,
        vmon3.neutron_serial,
    )
}

fn map_client_err(err: DetectiveXError) -> Result<AsciiResponse> {
    match err {
        DetectiveXError::InvalidParameter { .. } => {
            Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
        }
        DetectiveXError::DeviceBusy => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_BUSY)),
        DetectiveXError::UnsupportedFeature { .. } => {
            Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_UNSUPPORTED))
        }
        DetectiveXError::CommandRejected {
            macro_code,
            micro_code,
        } => Ok(AsciiResponse::with_status(None, macro_code, micro_code)),
        other @ (DetectiveXError::AlreadyAcquiring
        | DetectiveXError::DeviceNotFound(_)
        | DetectiveXError::Http { .. }
        | DetectiveXError::Io(_)
        | DetectiveXError::Protocol(_)
        | DetectiveXError::Timeout(_)
        | DetectiveXError::Usb(_)) => Err(other),
    }
}

fn mask_u8(val: u32) -> u8 {
    u8::try_from(val & 0xFF).unwrap_or(0)
}

fn mask_u16(val: u32) -> u16 {
    u16::try_from(val & 0xFFFF).unwrap_or(0)
}

fn one_arg(line: &ParsedLine) -> std::result::Result<&RawArg, AsciiResponse> {
    let args = validate_arg_count(line, 1, 1)?;
    let [arg] = args else {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS));
    };
    Ok(arg)
}

fn one_or_two_args(
    line: &ParsedLine,
) -> std::result::Result<(&RawArg, Option<&RawArg>), AsciiResponse> {
    let args = validate_arg_count(line, 1, 2)?;
    match args {
        [first] => Ok((first, None)),
        [first, second] => Ok((first, Some(second))),
        _ => Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS)),
    }
}

fn optional_u32_arg(line: &ParsedLine, default: u32) -> std::result::Result<u32, AsciiResponse> {
    match zero_or_one_arg(line)? {
        Some(arg) => parse_u32_arg(arg),
        None => Ok(default),
    }
}

fn parse_audio_volume_arg(raw: u32) -> Result<AudioVolume> {
    match raw {
        0 => Ok(AudioVolume::Mute),
        1 => Ok(AudioVolume::Soft),
        2 => Ok(AudioVolume::Medium),
        3 => Ok(AudioVolume::Loud),
        _ => Err(DetectiveXError::invalid_parameter(
            "audio_volume",
            format!("must be 0..=3, got {raw}"),
        )),
    }
}

fn parse_calibration_interval_arg(raw: u32) -> Result<CalibrationInterval> {
    match raw {
        0 => Ok(CalibrationInterval::Minutes30),
        1 => Ok(CalibrationInterval::Minutes60),
        2 => Ok(CalibrationInterval::Minutes90),
        3 => Ok(CalibrationInterval::Minutes120),
        _ => Err(DetectiveXError::invalid_parameter(
            "calibration_interval",
            format!("must be 0..=3, got {raw}"),
        )),
    }
}

fn parse_clicker_sensitivity_arg(raw: u32) -> Result<ClickerSensitivity> {
    match raw {
        0 => Ok(ClickerSensitivity::Maximum),
        1 => Ok(ClickerSensitivity::High),
        2 => Ok(ClickerSensitivity::Medium),
        3 => Ok(ClickerSensitivity::Low),
        _ => Err(DetectiveXError::invalid_parameter(
            "clicker_sensitivity",
            format!("must be 0..=3, got {raw}"),
        )),
    }
}

fn parse_sample_trigger_arg(raw: u32) -> Result<SampleTriggerMode> {
    match raw {
        0 => Ok(SampleTriggerMode::Lld),
        1 => Ok(SampleTriggerMode::PeakDetect),
        2 => Ok(SampleTriggerMode::Random),
        3 => Ok(SampleTriggerMode::Gate),
        _ => Err(DetectiveXError::invalid_parameter(
            "sample_trigger",
            format!("must be 0..=3, got {raw}"),
        )),
    }
}

fn parse_verify_args(line: &ParsedLine) -> std::result::Result<(f64, i32), AsciiResponse> {
    let (raw_val, raw_delta) = one_or_two_args(line)?;
    let val = parse_f64_arg(raw_val)?;
    let delta = raw_delta.map(parse_i32_arg).transpose()?.unwrap_or(0_i32);
    Ok((val, delta))
}

fn saturating_u16(val: u32) -> u16 {
    u16::try_from(val).unwrap_or(u16::MAX)
}

const fn split_acq_cmd(cmd: AcqCmd) -> CmdSplit<AcqAction, AcqQuery> {
    match cmd {
        AcqCmd::Clear => CmdSplit::First(AcqAction::Clear),
        AcqCmd::ClearAll => CmdSplit::First(AcqAction::ClearAll),
        AcqCmd::ClearCounters => CmdSplit::First(AcqAction::ClearCounters),
        AcqCmd::ClearData => CmdSplit::First(AcqAction::ClearData),
        AcqCmd::ClearList => CmdSplit::First(AcqAction::ClearList),
        AcqCmd::ClearPresets => CmdSplit::First(AcqAction::ClearPresets),
        AcqCmd::SetModeList => CmdSplit::First(AcqAction::SetModeList),
        AcqCmd::SetModePha => CmdSplit::First(AcqAction::SetModePha),
        AcqCmd::SetModeSample => CmdSplit::First(AcqAction::SetModeSample),
        AcqCmd::ShowActive => CmdSplit::Second(AcqQuery::ShowActive),
        AcqCmd::ShowLive => CmdSplit::Second(AcqQuery::ShowLive),
        AcqCmd::ShowMode => CmdSplit::Second(AcqQuery::ShowMode),
        AcqCmd::ShowModeMca => CmdSplit::Second(AcqQuery::ShowModeMca),
        AcqCmd::ShowStatus => CmdSplit::Second(AcqQuery::ShowStatus),
        AcqCmd::ShowTrue => CmdSplit::Second(AcqQuery::ShowTrue),
        AcqCmd::Start => CmdSplit::Second(AcqQuery::Start),
        AcqCmd::Stop => CmdSplit::Second(AcqQuery::Stop),
    }
}

const fn split_amp_cmd(cmd: AmpCmd) -> CmdSplit<AmpAction, AmpQuery> {
    match cmd {
        AmpCmd::DisablePzAuto => CmdSplit::First(AmpAction::DisablePzAuto),
        AmpCmd::EnablePzAuto => CmdSplit::First(AmpAction::EnablePzAuto),
        AmpCmd::SetGainCoarse => CmdSplit::First(AmpAction::SetGainCoarse),
        AmpCmd::SetGainConversion => CmdSplit::First(AmpAction::SetGainConversion),
        AmpCmd::SetGainFast => CmdSplit::First(AmpAction::SetGainFast),
        AmpCmd::SetGainFine => CmdSplit::First(AmpAction::SetGainFine),
        AmpCmd::SetLld => CmdSplit::First(AmpAction::SetLld),
        AmpCmd::SetPz => CmdSplit::First(AmpAction::SetPz),
        AmpCmd::SetUld => CmdSplit::First(AmpAction::SetUld),
        AmpCmd::StartPzAuto => CmdSplit::First(AmpAction::StartPzAuto),
        AmpCmd::StopPzAuto => CmdSplit::First(AmpAction::StopPzAuto),
        AmpCmd::ShowGainCoarse => CmdSplit::Second(AmpQuery::GainCoarse),
        AmpCmd::ShowGainConversion => CmdSplit::Second(AmpQuery::GainConversion),
        AmpCmd::ShowGainFast => CmdSplit::Second(AmpQuery::GainFast),
        AmpCmd::ShowGainFine => CmdSplit::Second(AmpQuery::GainFine),
        AmpCmd::ShowLld => CmdSplit::Second(AmpQuery::Lld),
        AmpCmd::ShowPz => CmdSplit::Second(AmpQuery::Pz),
        AmpCmd::ShowUld => CmdSplit::Second(AmpQuery::Uld),
    }
}

const fn split_cooler_cmd(cmd: CoolerCmd) -> CmdSplit<CoolerAction, CoolerQuery> {
    match cmd {
        CoolerCmd::DisableCooler => CmdSplit::First(CoolerAction::DisableCooler),
        CoolerCmd::EnableCooler => CmdSplit::First(CoolerAction::EnableCooler),
        CoolerCmd::SetSetpointCooler => CmdSplit::First(CoolerAction::SetSetpointCooler),
        CoolerCmd::SetVoltageCooler => CmdSplit::First(CoolerAction::SetVoltageCooler),
        CoolerCmd::ShowBatteryLife => CmdSplit::First(CoolerAction::ShowBatteryLife),
        CoolerCmd::ShowCooler => CmdSplit::First(CoolerAction::ShowCooler),
        CoolerCmd::ShowDetectorTemperature => {
            CmdSplit::First(CoolerAction::ShowDetectorTemperature)
        }
        CoolerCmd::ShowDose => CmdSplit::First(CoolerAction::ShowDose),
        CoolerCmd::ShowNeutronCount => CmdSplit::First(CoolerAction::ShowNeutronCount),
        CoolerCmd::ShowCoolerStatus => CmdSplit::Second(CoolerQuery::ShowCoolerStatus),
        CoolerCmd::ShowCrm => CmdSplit::Second(CoolerQuery::ShowCrm),
        CoolerCmd::ShowGps => CmdSplit::Second(CoolerQuery::ShowGps),
        CoolerCmd::ShowHprds => CmdSplit::Second(CoolerQuery::ShowHprds),
        CoolerCmd::ShowHprdsBinary => CmdSplit::Second(CoolerQuery::ShowHprdsBinary),
        CoolerCmd::ShowStatusCooler => CmdSplit::Second(CoolerQuery::ShowStatusCooler),
        CoolerCmd::ShowVmon => CmdSplit::Second(CoolerQuery::ShowVmon),
        CoolerCmd::ShowVmon3 => CmdSplit::Second(CoolerQuery::ShowVmon3),
        CoolerCmd::ShowVmonBinary => CmdSplit::Second(CoolerQuery::ShowVmonBinary),
    }
}

const fn split_hv_cmd(cmd: HvCmd) -> CmdSplit<HvAction, HvQuery> {
    match cmd {
        HvCmd::ClearHvHealth => CmdSplit::First(HvAction::ClearHvHealth),
        HvCmd::DisableHv => CmdSplit::First(HvAction::DisableHv),
        HvCmd::EnableHv => CmdSplit::First(HvAction::EnableHv),
        HvCmd::ListHv => CmdSplit::First(HvAction::ListHv),
        HvCmd::SetHv => CmdSplit::First(HvAction::SetHv),
        HvCmd::SetHvNegative => CmdSplit::First(HvAction::SetHvNegative),
        HvCmd::SetHvPositive => CmdSplit::First(HvAction::SetHvPositive),
        HvCmd::SetShutdownOrtec => CmdSplit::First(HvAction::SetShutdownOrtec),
        HvCmd::SetShutdownSmart => CmdSplit::First(HvAction::SetShutdownSmart),
        HvCmd::SetShutdownTtl => CmdSplit::First(HvAction::SetShutdownTtl),
        HvCmd::ShowHv => CmdSplit::Second(HvQuery::Hv),
        HvCmd::ShowHvActual => CmdSplit::Second(HvQuery::HvActual),
        HvCmd::ShowHvHealth => CmdSplit::Second(HvQuery::HvHealth),
        HvCmd::ShowHvLimit => CmdSplit::Second(HvQuery::HvLimit),
        HvCmd::ShowHvPolarity => CmdSplit::Second(HvQuery::HvPolarity),
        HvCmd::ShowHvTarget => CmdSplit::Second(HvQuery::HvTarget),
        HvCmd::ShowShutdown => CmdSplit::Second(HvQuery::Shutdown),
        HvCmd::ShowShutdownActual => CmdSplit::Second(HvQuery::ShutdownActual),
    }
}

const fn split_insight_cmd(cmd: InsightCmd) -> CmdSplit<InsightAction, InsightQuery> {
    match cmd {
        InsightCmd::ClearRoi => CmdSplit::First(InsightAction::ClearRoi),
        InsightCmd::DisableThresholdAutomatic => {
            CmdSplit::First(InsightAction::DisableThresholdAutomatic)
        }
        InsightCmd::EnableThresholdAutomatic => {
            CmdSplit::First(InsightAction::EnableThresholdAutomatic)
        }
        InsightCmd::Sample => CmdSplit::First(InsightAction::Sample),
        InsightCmd::SetDelaySample => CmdSplit::First(InsightAction::SetDelaySample),
        InsightCmd::SetLengthSample => CmdSplit::First(InsightAction::SetLengthSample),
        InsightCmd::SetRoi => CmdSplit::First(InsightAction::SetRoi),
        InsightCmd::SetRoiSample => CmdSplit::First(InsightAction::SetRoiSample),
        InsightCmd::SetThresholdNegative => CmdSplit::First(InsightAction::SetThresholdNegative),
        InsightCmd::SetThresholdPositive => CmdSplit::First(InsightAction::SetThresholdPositive),
        InsightCmd::SetTriggerSample => CmdSplit::First(InsightAction::SetTriggerSample),
        InsightCmd::ShowDelaySample => CmdSplit::Second(InsightQuery::DelaySample),
        InsightCmd::ShowLengthSample => CmdSplit::Second(InsightQuery::LengthSample),
        InsightCmd::ShowNextRoi => CmdSplit::Second(InsightQuery::NextRoi),
        InsightCmd::ShowRoi => CmdSplit::Second(InsightQuery::Roi),
        InsightCmd::ShowRoiSample => CmdSplit::Second(InsightQuery::RoiSample),
        InsightCmd::ShowThresholdAutomatic => CmdSplit::Second(InsightQuery::ThresholdAutomatic),
        InsightCmd::ShowThresholdNegative => CmdSplit::Second(InsightQuery::ThresholdNegative),
        InsightCmd::ShowThresholdPositive => CmdSplit::Second(InsightQuery::ThresholdPositive),
        InsightCmd::ShowTriggerSample => CmdSplit::Second(InsightQuery::TriggerSample),
    }
}

const fn split_nuclide_audio_cmd(
    cmd: NuclideAudioCmd,
) -> CmdSplit<NuclideAudioAction, NuclideAudioQuery> {
    match cmd {
        NuclideAudioCmd::ClearNuclideAll => CmdSplit::First(NuclideAudioAction::ClearNuclideAll),
        NuclideAudioCmd::DisableCalibrationAuto => {
            CmdSplit::First(NuclideAudioAction::DisableCalibrationAuto)
        }
        NuclideAudioCmd::DisableClicker => CmdSplit::First(NuclideAudioAction::DisableClicker),
        NuclideAudioCmd::DisableNuclide => CmdSplit::First(NuclideAudioAction::DisableNuclide),
        NuclideAudioCmd::DoId => CmdSplit::First(NuclideAudioAction::DoId),
        NuclideAudioCmd::EnableCalibrationAuto => {
            CmdSplit::First(NuclideAudioAction::EnableCalibrationAuto)
        }
        NuclideAudioCmd::EnableClicker => CmdSplit::First(NuclideAudioAction::EnableClicker),
        NuclideAudioCmd::EnableNuclide => CmdSplit::First(NuclideAudioAction::EnableNuclide),
        NuclideAudioCmd::SetCalibrationInterval => {
            CmdSplit::First(NuclideAudioAction::SetCalibrationInterval)
        }
        NuclideAudioCmd::SetClickerSensitivity => {
            CmdSplit::First(NuclideAudioAction::SetClickerSensitivity)
        }
        NuclideAudioCmd::SetVolumeHeadphone => {
            CmdSplit::First(NuclideAudioAction::SetVolumeHeadphone)
        }
        NuclideAudioCmd::SetVolumeSpeaker => CmdSplit::First(NuclideAudioAction::SetVolumeSpeaker),
        NuclideAudioCmd::ShowCalibrationAuto => {
            CmdSplit::Second(NuclideAudioQuery::CalibrationAuto)
        }
        NuclideAudioCmd::ShowCalibrationInterval => {
            CmdSplit::Second(NuclideAudioQuery::CalibrationInterval)
        }
        NuclideAudioCmd::ShowClicker => CmdSplit::Second(NuclideAudioQuery::Clicker),
        NuclideAudioCmd::ShowClickerSensitivity => {
            CmdSplit::Second(NuclideAudioQuery::ClickerSensitivity)
        }
        NuclideAudioCmd::ShowIsotope => CmdSplit::Second(NuclideAudioQuery::Isotope),
        NuclideAudioCmd::ShowIsotopeCount => CmdSplit::Second(NuclideAudioQuery::IsotopeCount),
        NuclideAudioCmd::ShowNuclide => CmdSplit::Second(NuclideAudioQuery::Nuclide),
        NuclideAudioCmd::ShowReport => CmdSplit::Second(NuclideAudioQuery::Report),
        NuclideAudioCmd::ShowReportLines => CmdSplit::Second(NuclideAudioQuery::ReportLines),
        NuclideAudioCmd::ShowVolumeHeadphone => {
            CmdSplit::Second(NuclideAudioQuery::VolumeHeadphone)
        }
        NuclideAudioCmd::ShowVolumeSpeaker => CmdSplit::Second(NuclideAudioQuery::VolumeSpeaker),
    }
}

const fn split_shaping_cmd(cmd: ShapingCmd) -> CmdSplit<ShapingAction, ShapingQuery> {
    match cmd {
        ShapingCmd::DisableBlrestoreAuto => CmdSplit::First(ShapingAction::DisableBlrestoreAuto),
        ShapingCmd::DisableLfr => CmdSplit::First(ShapingAction::DisableLfr),
        ShapingCmd::EnableBlrestoreAuto => CmdSplit::First(ShapingAction::EnableBlrestoreAuto),
        ShapingCmd::EnableLfr => CmdSplit::First(ShapingAction::EnableLfr),
        ShapingCmd::SetInputNegative => CmdSplit::First(ShapingAction::SetInputNegative),
        ShapingCmd::SetInputPositive => CmdSplit::First(ShapingAction::SetInputPositive),
        ShapingCmd::SetShapingCusp => CmdSplit::First(ShapingAction::SetShapingCusp),
        ShapingCmd::SetBlrestore => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::Blrestore))
        }
        ShapingCmd::SetCorrectionAll => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::CorrectionAll))
        }
        ShapingCmd::SetCorrectionFlattop => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::CorrectionFlattop))
        }
        ShapingCmd::SetDelayCollection => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::DelayCollection))
        }
        ShapingCmd::SetShapingFlattop => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::ShapingFlattop))
        }
        ShapingCmd::SetShapingRisetime => {
            CmdSplit::Second(ShapingQuery::FloatSet(ShapingFloatSet::ShapingRisetime))
        }
        ShapingCmd::ListShapingFlattop => CmdSplit::Second(ShapingQuery::ListShapingFlattop),
        ShapingCmd::ListShapingRisetime => CmdSplit::Second(ShapingQuery::ListShapingRisetime),
        ShapingCmd::ShowBlrestore => CmdSplit::Second(ShapingQuery::ShowBlrestore),
        ShapingCmd::ShowBlrestoreAuto => CmdSplit::Second(ShapingQuery::ShowBlrestoreAuto),
        ShapingCmd::ShowCorrectionFlattop => CmdSplit::Second(ShapingQuery::ShowCorrectionFlattop),
        ShapingCmd::ShowDelayCollection => CmdSplit::Second(ShapingQuery::ShowDelayCollection),
        ShapingCmd::ShowInputPolarity => CmdSplit::Second(ShapingQuery::ShowInputPolarity),
        ShapingCmd::ShowLfr => CmdSplit::Second(ShapingQuery::ShowLfr),
        ShapingCmd::ShowShapingCusp => CmdSplit::Second(ShapingQuery::ShowShapingCusp),
        ShapingCmd::ShowShapingFlattop => CmdSplit::Second(ShapingQuery::ShowShapingFlattop),
        ShapingCmd::ShowShapingRisetime => CmdSplit::Second(ShapingQuery::ShowShapingRisetime),
    }
}

const fn split_stab_cmd(cmd: StabCmd) -> CmdSplit<StabAction, StabQuery> {
    match cmd {
        StabCmd::DisableGainStabilizer => CmdSplit::First(StabAction::DisableGainStabilizer),
        StabCmd::DisableZeroStabilizer => CmdSplit::First(StabAction::DisableZeroStabilizer),
        StabCmd::EnableGainStabilizer => CmdSplit::First(StabAction::EnableGainStabilizer),
        StabCmd::EnableZeroStabilizer => CmdSplit::First(StabAction::EnableZeroStabilizer),
        StabCmd::InitGainStabilizer => CmdSplit::First(StabAction::InitGainStabilizer),
        StabCmd::InitZeroStabilizer => CmdSplit::First(StabAction::InitZeroStabilizer),
        StabCmd::SetGainAdjustment => CmdSplit::First(StabAction::SetGainAdjustment),
        StabCmd::SetPeakAlignment => CmdSplit::First(StabAction::SetPeakAlignment),
        StabCmd::SetWindowGain => CmdSplit::First(StabAction::SetWindowGain),
        StabCmd::SetWindowZero => CmdSplit::First(StabAction::SetWindowZero),
        StabCmd::SetZeroAdjustment => CmdSplit::First(StabAction::SetZeroAdjustment),
        StabCmd::ShowGainAdjustment => CmdSplit::Second(StabQuery::GainAdjustment),
        StabCmd::ShowGainChannel => CmdSplit::Second(StabQuery::GainChannel),
        StabCmd::ShowGainStabilizer => CmdSplit::Second(StabQuery::GainStabilizer),
        StabCmd::ShowGainWidth => CmdSplit::Second(StabQuery::GainWidth),
        StabCmd::ShowPeakAlignment => CmdSplit::Second(StabQuery::PeakAlignment),
        StabCmd::ShowWindowGain => CmdSplit::Second(StabQuery::WindowGain),
        StabCmd::ShowWindowZero => CmdSplit::Second(StabQuery::WindowZero),
        StabCmd::ShowZeroAdjustment => CmdSplit::Second(StabQuery::ZeroAdjustment),
        StabCmd::ShowZeroChannel => CmdSplit::Second(StabQuery::ZeroChannel),
        StabCmd::ShowZeroStabilizer => CmdSplit::Second(StabQuery::ZeroStabilizer),
        StabCmd::ShowZeroWidth => CmdSplit::Second(StabQuery::ZeroWidth),
    }
}

fn three_args(
    line: &ParsedLine,
) -> std::result::Result<(&RawArg, &RawArg, &RawArg), AsciiResponse> {
    let args = validate_arg_count(line, 3, 3)?;
    let [first, second, third] = args else {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS));
    };
    Ok((first, second, third))
}

fn two_args(line: &ParsedLine) -> std::result::Result<(&RawArg, &RawArg), AsciiResponse> {
    let args = validate_arg_count(line, 2, 2)?;
    let [first, second] = args else {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS));
    };
    Ok((first, second))
}

fn zero_args(line: &ParsedLine) -> std::result::Result<(), AsciiResponse> {
    let _ = validate_arg_count(line, 0, 0)?;
    Ok(())
}

fn zero_or_one_arg(line: &ParsedLine) -> std::result::Result<Option<&RawArg>, AsciiResponse> {
    let args = validate_arg_count(line, 0, 1)?;
    match args {
        [] => Ok(None),
        [arg] => Ok(Some(arg)),
        _ => Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS)),
    }
}

fn zero_or_two_args(
    line: &ParsedLine,
) -> std::result::Result<Option<(&RawArg, &RawArg)>, AsciiResponse> {
    let args = validate_arities(line, &[0, 2])?;
    match args {
        [] => Ok(None),
        [first, second] => Ok(Some((first, second))),
        _ => Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::transport::{BoxFuture, DetectiveUsbVariant, MockUsbTransport};
    use crate::types::ortec_checksum;

    struct RejectFeaturesTransport {
        inner: MockUsbTransport,
    }

    impl UsbTransport for RejectFeaturesTransport {
        fn fs_dialog<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
            expected_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            if matches!(
                tx,
                &[lo, hi, ..] if u16::from_le_bytes([lo, hi]) == opcodes::SHOW_FEATURES
            ) {
                return Box::pin(async { Ok(vec![0x83, 0x85]) });
            }
            self.inner.fs_dialog(tx, expected_rx_len)
        }

        fn hs_dialog<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            self.inner.hs_dialog(tx, max_rx_len)
        }

        fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            self.inner.raw_fs_read(max_rx_len)
        }

        fn raw_fs_write<'transport>(
            &'transport mut self,
            tx: &'transport [u8],
        ) -> BoxFuture<'transport, Result<()>> {
            self.inner.raw_fs_write(tx)
        }

        fn serial_number(&self) -> Option<&str> {
            self.inner.serial_number()
        }

        fn variant(&self) -> DetectiveUsbVariant {
            self.inner.variant()
        }
    }

    fn longest_common_prefix_len(first: &str, second: &str) -> usize {
        first
            .bytes()
            .zip(second.bytes())
            .take_while(|(lhs, rhs)| lhs == rhs)
            .count()
    }

    #[test]
    fn command_table_has_zero_prefix_abbreviation_collisions() {
        for (entry_idx, entry) in DETECTIVE_CMD_TABLE.iter().enumerate() {
            assert!(
                !entry.parts.is_empty(),
                "entry {entry_idx} ({:?}) has empty parts",
                entry.id
            );
            assert_eq!(
                entry.parts.len(),
                entry.min_lens.len(),
                "entry {entry_idx} ({:?}) parts/min_lens mismatch",
                entry.id
            );
            for (&part, &min_len) in entry.parts.iter().zip(entry.min_lens.iter()) {
                assert!(
                    min_len >= 1 && min_len <= part.len(),
                    "entry {entry_idx} ({:?}) token {part:?} has invalid min_len {min_len}",
                    entry.id
                );
                assert!(
                    part.bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()),
                    "entry {entry_idx} ({:?}) token {part:?} must be uppercase ASCII",
                    entry.id
                );
            }

            // Canonical full tokens resolve to entry.id.
            let full: Vec<String> = entry.parts.iter().map(|&token| token.to_owned()).collect();
            assert_eq!(
                match_command(DETECTIVE_CMD_TABLE, &full),
                Some(entry.id),
                "full command {full:?} failed to resolve"
            );

            // Minimum-length abbreviation resolves unambiguously to entry.id.
            let abbrev: Vec<String> = entry
                .parts
                .iter()
                .zip(entry.min_lens.iter())
                .map(|(&token, &min_len)| token.get(..min_len).unwrap().to_owned())
                .collect();
            assert_eq!(
                match_command(DETECTIVE_CMD_TABLE, &abbrev),
                Some(entry.id),
                "min-length abbreviation {abbrev:?} for {full:?} collided or failed to resolve"
            );

            // Mathematical pairwise non-collision proof across ALL distinct command IDs.
            for other in DETECTIVE_CMD_TABLE.iter().skip(entry_idx + 1) {
                if entry.id == other.id || entry.parts.len() != other.parts.len() {
                    continue;
                }
                let all_tokens_overlap = entry
                    .parts
                    .iter()
                    .zip(entry.min_lens.iter())
                    .zip(other.parts.iter().zip(other.min_lens.iter()))
                    .all(|((&part1, &min1), (&part2, &min2))| {
                        longest_common_prefix_len(part1, part2) >= min1.max(min2)
                    });
                assert!(
                    !all_tokens_overlap,
                    "prefix collision between {:?} ({:?}, min {:?}) and {:?} ({:?}, min {:?})",
                    entry.id, entry.parts, entry.min_lens, other.id, other.parts, other.min_lens
                );
            }
        }
    }

    #[tokio::test]
    async fn error_boundary_protocol_vs_transport_and_variant_restrictions() {
        // Legacy Detective (PID 0x0010): no List Mode, no View 1, no SHOW_CRM 3
        let mock = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Unknown command -> Ok(%129001082)
        let unk = client.send_ascii("NO_SUCH_COMMAND").await.unwrap();
        assert!(!unk.is_ok());
        assert_eq!(unk.macro_code, 129);
        assert_eq!(unk.micro_code, 1);
        assert_eq!(unk.status, "%129001082");
        assert_eq!(unk.raw_wire(), "%129001082\r");

        // Bad checksum -> Ok(%130128084)
        let bad_cs = client.send_ascii("SET_HV 3000 000").await.unwrap();
        assert_eq!(bad_cs.macro_code, 130);
        assert_eq!(bad_cs.micro_code, 128);
        assert_eq!(bad_cs.status, "%130128084");

        // Bad argument range -> Ok(%131129086)
        let bad_range = client.send_ascii("SET_HV 9999").await.unwrap();
        assert_eq!(bad_range.macro_code, 131);
        assert_eq!(bad_range.micro_code, 129);
        assert_eq!(bad_range.status, "%131129086");

        // Wrong argument count -> Ok(%131133081)
        let bad_arity = client.send_ascii("SET_HV").await.unwrap();
        assert_eq!(bad_arity.macro_code, 131);
        assert_eq!(bad_arity.micro_code, 133);
        assert_eq!(bad_arity.status, "%131133081");

        // Variant-unsupported commands -> Ok(%131128085)
        for cmd in ["SHOW_CRM 3", "SET_VIEW 1", "SET_MODE_LIST"] {
            let resp = client.send_ascii(cmd).await.unwrap();
            assert!(
                !resp.is_ok(),
                "{cmd} should be rejected on legacy Detective"
            );
            assert_eq!(resp.macro_code, 131, "{cmd}");
            assert_eq!(resp.micro_code, 128, "{cmd}");
            assert_eq!(resp.status, "%131128085", "{cmd}");
        }

        // Explicitly rejected stub -> Ok(%131133081)
        let stub = client.send_ascii("SHOW_MARKER").await.unwrap();
        assert_eq!(stub.status, "%131133081");

        // Device CommandRejected -> Ok(%<mac><mic><cs>)
        let mut mock2 = client.into_inner();
        mock2.inject_next_error(DetectiveXError::CommandRejected {
            macro_code: 131,
            micro_code: 135,
        });
        let client2 = DetectiveXUsb::from_transport(mock2);
        let rejected = client2.send_ascii("START").await.unwrap();
        assert_eq!(rejected.macro_code, 131);
        assert_eq!(rejected.micro_code, 135);
        assert_eq!(rejected.status, "%131135083");

        // Genuine transport failure -> Err(DetectiveXError)
        let mut mock3 = client2.into_inner();
        mock3.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(50)));
        let client3 =
            DetectiveXUsb::from_transport(mock3).with_retry_policy(RetryPolicy::NonIdempotent);
        assert!(matches!(
            client3.send_ascii("SHOW_VERSION").await,
            Err(DetectiveXError::Timeout(_))
        ));
    }

    #[tokio::test]
    async fn rounding_warnings_and_exact_status_checksums() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Exact step -> %000000069
        let exact = client
            .send_ascii("SET_SHAPING_RISETIME 12.0")
            .await
            .unwrap();
        assert!(exact.is_ok());
        assert_eq!(exact.status, "%000000069");
        assert_eq!(exact.micro_code, 0);

        // Rounded step -> %000064079
        let rounded_rise = client
            .send_ascii("SET_SHAPING_RISETIME 12.1")
            .await
            .unwrap();
        assert!(rounded_rise.is_ok());
        assert_eq!(rounded_rise.status, "%000064079");
        assert_eq!(rounded_rise.micro_code, 64);

        let rounded_flat = client.send_ascii("SET_SHAPING_FLATTOP 0.84").await.unwrap();
        assert!(rounded_flat.is_ok());
        assert_eq!(rounded_flat.status, "%000064079");

        let rounded_corr = client
            .send_ascii("SET_CORRECTION_FLATTOP 0.004")
            .await
            .unwrap();
        assert!(rounded_corr.is_ok());
        assert_eq!(rounded_corr.status, "%000064079");

        let rounded_blr = client.send_ascii("SET_BLRESTORE 50.4").await.unwrap();
        assert!(rounded_blr.is_ok());
        assert_eq!(rounded_blr.status, "%000064079");

        let rounded_fg = client.send_ascii("SET_GAIN_FINE 0.500002").await.unwrap();
        assert!(rounded_fg.is_ok());
        assert_eq!(rounded_fg.status, "%000064079");

        // Exact fine gain (98304 / 196608 = 0.5) -> %000000069
        let exact_fg = client.send_ascii("SET_GAIN_FINE 0.5").await.unwrap();
        assert_eq!(exact_fg.status, "%000000069");
    }

    #[tokio::test]
    async fn show_hprds_matches_exact_13_field_sprintf_positions() {
        let mut hprds = [0_u8; 47];
        // Populate every single field with a distinct sentinel value to prove exact ordering!
        hprds[0x00..0x04].copy_from_slice(&1001_u32.to_be_bytes()); // 1st: truetime
        hprds[0x04..0x08].copy_from_slice(&1002_u32.to_be_bytes()); // 2nd: livetime
        hprds[0x08..0x0C].copy_from_slice(&1003_u32.to_be_bytes()); // 3rd: gm
        hprds[0x0C..0x10].copy_from_slice(&1004_u32.to_be_bytes()); // 4th: neutrons
        hprds[0x10..0x14].copy_from_slice(&1008_u32.to_be_bytes()); // 8th: gammas
        hprds[0x14..0x18].copy_from_slice(&1011_u32.to_be_bytes()); // 11th: ExtCnts
        hprds[0x18..0x1C].copy_from_slice(&1012_u32.to_be_bytes()); // 12th: ExtCnts2
        hprds[0x1C..0x20].copy_from_slice(&1010_u32.to_be_bytes()); // 10th: gm2
        hprds[0x20..0x24].copy_from_slice(&1006_u32.to_be_bytes()); // 6th: crm
        hprds[0x24..0x28].copy_from_slice(&1009_u32.to_be_bytes()); // 9th: SequenceNumber
        hprds[0x28..0x2C].copy_from_slice(&7.25_f32.to_be_bytes()); // 7th: Dose
        hprds[0x2C..0x2E].copy_from_slice(&(-5_i16).to_be_bytes()); // 5th: GainAdj
        hprds[0x2E] = 13; // 13th: ExternalInputs

        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock.set_hprds_bytes(hprds);
        let client = DetectiveXUsb::from_transport(mock);

        // SHOW_HPRDS sends ASCII opcode 0x0193
        let ascii_resp = client.send_ascii("SHOW_HPRDS").await.unwrap();
        assert!(ascii_resp.is_ok());
        assert_eq!(
            ascii_resp.data.as_deref(),
            Some("$F500 490 12 3 0 42 0.15 420 1 0 0 0 0")
        );

        // SHOW_HPRDS_BINARY sends binary opcode 0x01CC and formats the 13-field comma string
        let bin_resp = client.send_ascii("SHOW_HPRDS_BINARY").await.unwrap();
        assert!(bin_resp.is_ok());
        assert_eq!(
            bin_resp.data.as_deref(),
            Some("$F 1001,1002,1003,1004,-5,1006, 7.25,1008,1009,1010,1011,1012,13")
        );
        let fields: Vec<&str> = bin_resp
            .data
            .as_deref()
            .unwrap()
            .strip_prefix("$F")
            .unwrap()
            .split(',')
            .map(str::trim)
            .collect();
        assert_eq!(
            fields,
            [
                "1001", "1002", "1003", "1004", "-5", "1006", "7.25", "1008", "1009", "1010",
                "1011", "1012", "13"
            ]
        );

        // Verify exact wire opcodes sent for each command
        let inner_mock = client.into_inner();
        let sent_ops: Vec<u16> = inner_mock
            .exchanges()
            .iter()
            .filter_map(|exchange| match exchange.tx.as_slice() {
                &[lo, hi, ..] => Some(u16::from_le_bytes([lo, hi])),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent_ops,
            vec![opcodes::SHOW_HPRDS, opcodes::SHOW_HPRDS_BINARY]
        );
    }

    #[tokio::test]
    async fn explicit_set_window_survives_lazy_conversion_gain_query_and_zero_arg_resets() {
        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        mock.set_pha_view0(&[0; 150]);
        let client = DetectiveXUsb::from_transport(mock);

        // Explicitly configure window BEFORE any conversion-gain query has occurred.
        assert!(
            client
                .send_ascii("SET_WINDOW 100 50")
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
            Some(format_d(100, 50).as_str())
        );

        // Both SHOW_INTEGRAL (0-arg) and amp().set_lld(...) call ensure_conversion_gain().
        // Neither may clobber the explicitly configured window.
        assert!(client.send_ascii("SHOW_INTEGRAL").await.unwrap().is_ok());
        client.amp().set_lld(10).await.unwrap();
        assert_eq!(
            client
                .send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(100, 50).as_str())
        );

        // 0-arg SET_WINDOW queries SHOW_GAIN_CONVERSION and resets to (0, conv_gain).
        assert!(client.send_ascii("SET_WINDOW").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_WINDOW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x4000).as_str())
        );
    }

    #[tokio::test]
    async fn show_features_and_list_shaping_risetime_respect_variant_rules() {
        // Legacy Detective PID 0x0010 version >= 305 vs < 305 MIOFEAT_PINGPONG rule
        let det_305 = DetectiveXUsb::connect_transport(RejectFeaturesTransport {
            inner: MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-305"),
        })
        .await
        .unwrap();
        let f305 = det_305.send_ascii("SHOW_FEATURES").await.unwrap();
        assert!(f305.is_ok());
        let words_305: Vec<u32> = f305
            .data
            .as_deref()
            .unwrap()
            .strip_prefix("FEATURES ")
            .unwrap()
            .split_whitespace()
            .map(|word| word.parse::<u32>().unwrap())
            .collect();
        assert_eq!(words_305.len(), 4);
        assert_ne!(
            words_305.get(3).copied().unwrap_or(0) & protocol::MIOFEAT_PINGPONG_W3_BIT,
            0
        );

        let det_304 = DetectiveXUsb::connect_transport(RejectFeaturesTransport {
            inner: MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-304"),
        })
        .await
        .unwrap();
        let f304 = det_304.send_ascii("SHOW_FEATURES").await.unwrap();
        let words_304: Vec<u32> = f304
            .data
            .as_deref()
            .unwrap()
            .strip_prefix("FEATURES ")
            .unwrap()
            .split_whitespace()
            .map(|word| word.parse::<u32>().unwrap())
            .collect();
        assert_eq!(
            words_304.get(3).copied().unwrap_or(0) & protocol::MIOFEAT_PINGPONG_W3_BIT,
            0
        );

        // LIST_SHAPING_RISETIME: IDM-200 ver[3] == 'M' -> 3.2..23.0 vs Detective-X -> 0.8..23.0
        let idm = DetectiveXUsb::connect_transport(
            MockUsbTransport::new(DetectiveUsbVariant::Idm200).with_version("DETM-350"),
        )
        .await
        .unwrap();
        let idm_list = idm.send_ascii("LIST_SHAPING_RISETIME").await.unwrap();
        assert_eq!(idm_list.data.as_deref(), Some("SHAP_RISE 3.2 23.0 16 115"));

        let dx = DetectiveXUsb::connect_transport(MockUsbTransport::new(
            DetectiveUsbVariant::DetectiveX,
        ))
        .await
        .unwrap();
        let dx_list = dx.send_ascii("LIST_SHAPING_RISETIME").await.unwrap();
        assert_eq!(dx_list.data.as_deref(), Some("SHAP_RISE 0.8 23.0 4 115"));
    }

    #[tokio::test]
    async fn set_gate_single_frame_clear_nuclide_cal_interval_and_date_time_work() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // SET_GATE emits strictly ONE frame (no fallthrough into SET_VOLTAGE_COOLER 0x01A7!)
        let mut inner_mock = client.into_inner();
        inner_mock.clear_exchanges();
        let reset_client = DetectiveXUsb::from_transport(inner_mock);

        assert!(reset_client.send_ascii("SET_GATE 2").await.unwrap().is_ok());
        let gate = reset_client.send_ascii("SHOW_GATE").await.unwrap();
        assert_eq!(gate.data.as_deref(), Some("$F2ANT"));

        // CLEAR_NUCLIDE_ALL sends opcode 0x00D0
        assert!(
            reset_client
                .send_ascii("CLEAR_NUCLIDE_ALL")
                .await
                .unwrap()
                .is_ok()
        );
        let iso_cnt = reset_client.send_ascii("SHOW_ISOTOPE_COUNT").await.unwrap();
        assert_eq!(
            iso_cnt.data.as_deref(),
            Some(format!("$C00000{:03}", ortec_checksum("$C00000")).as_str())
        );

        // SET/SHOW_CALIBRATION_INTERVAL (0x015D / 0x015C)
        assert!(
            reset_client
                .send_ascii("SET_CALIBRATION_INTERVAL 3")
                .await
                .unwrap()
                .is_ok()
        );
        let cal_int = reset_client
            .send_ascii("SHOW_CALIBRATION_INTERVAL")
            .await
            .unwrap();
        assert_eq!(cal_int.data.as_deref(), Some("$C00003090"));

        // SET_DATE / SHOW_DATE -> $N%3.3u%3.3u%3.3uccc in (day, month, year_2digit) order
        assert!(
            reset_client
                .send_ascii("SET_DATE 21, 12, 2026")
                .await
                .unwrap()
                .is_ok()
        );
        let date = reset_client.send_ascii("SHOW_DATE").await.unwrap();
        assert_eq!(date.data.as_deref(), Some("$N021012026048"));

        assert!(
            reset_client
                .send_ascii("SET_TIME 10, 54, 17")
                .await
                .unwrap()
                .is_ok()
        );
        let time = reset_client.send_ascii("SHOW_TIME").await.unwrap();
        assert_eq!(time.data.as_deref(), Some("$N010054017052"));

        // Inspect recorded USB opcodes directly: SET_GATE 2 sent 0x00F1 with NO 0x01A7!
        let recorded_mock = reset_client.into_inner();
        let opcodes_sent: Vec<u16> = recorded_mock
            .exchanges()
            .iter()
            .filter_map(|exchange| match exchange.tx.as_slice() {
                &[lo, hi, ..] => Some(u16::from_le_bytes([lo, hi])),
                _ => None,
            })
            .collect();
        assert!(opcodes_sent.contains(&opcodes::SET_GATE_ANTICOINCIDENT));
        assert!(!opcodes_sent.contains(&opcodes::SET_VOLTAGE_COOLER));
        assert!(opcodes_sent.contains(&opcodes::CLEAR_NUCLIDE_ALL));
        assert!(opcodes_sent.contains(&opcodes::SET_CALIBRATION_INTERVAL));
        assert!(opcodes_sent.contains(&opcodes::SHOW_CALIBRATION_INTERVAL));
        assert!(opcodes_sent.contains(&opcodes::SET_DATE));
        assert!(opcodes_sent.contains(&opcodes::SHOW_DATE));
    }

    #[tokio::test]
    async fn smoke_abbrevs_and_acquisition() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Abbreviations & case-insensitivity
        assert_eq!(
            client.send_ascii("sh_ver").await.unwrap().data.as_deref(),
            Some("$FDETX-410")
        );
        assert_eq!(
            client.send_ascii("SH_SNUM").await.unwrap().data.as_deref(),
            Some("$FMOCK-DX-0001")
        );

        // Acquisition, modes & View 1 on Detective-X
        assert!(client.send_ascii("SET_VIEW 1").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_VIEW")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$C00001088")
        );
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
        assert!(client.send_ascii("SET_MODE_PHA").await.unwrap().is_ok());
        assert!(client.send_ascii("START").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_ACTIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$C00001088")
        );
        assert!(client.send_ascii("STOP").await.unwrap().is_ok());
        assert!(client.send_ascii("CLEAR_COUNTERS").await.unwrap().is_ok());
        assert!(client.send_ascii("CLEAR_ALL").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_STATUS").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_LIVE").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_TRUE").await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn smoke_hv_enable_and_polarity() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // HV: verify exact $Dvvvvvsssssccc payloads across all 3 status bits (0x01 neg, 0x02 ok, 0x04 en)
        assert!(client.send_ascii("SET_HV 3500").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x02).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_HV_TARGET")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(3500, 0x02).as_str())
        );
        assert!(client.send_ascii("ENABLE_HV").await.unwrap().is_ok());
        assert_eq!(
            client.send_ascii("SHOW_HV").await.unwrap().data.as_deref(),
            Some(format_d(3500, 0x06).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_HV_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(3500, 0x06).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_HV_TARGET")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(3500, 0x06).as_str())
        );
        assert!(client.send_ascii("SET_HV_NEGATIVE").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_POLARITY")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FNEG")
        );
        assert_eq!(
            client.send_ascii("SHOW_HV").await.unwrap().data.as_deref(),
            Some(format_d(3500, 0x07).as_str())
        );
    }

    #[tokio::test]
    async fn smoke_hv_shutdown_and_disable() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        assert!(client.send_ascii("SET_HV 3500").await.unwrap().is_ok());
        assert!(client.send_ascii("ENABLE_HV").await.unwrap().is_ok());
        assert!(client.send_ascii("SET_HV_NEGATIVE").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_LIMIT")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$C05000092")
        );
        assert_eq!(
            client
                .send_ascii("SHOW_SHUTDOWN")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$F0SMA")
        );
        assert_eq!(
            client
                .send_ascii("SHOW_SHUTDOWN_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$IF")
        );
        assert!(client.send_ascii("SET_SHUTDOWN_TTL").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_SHUTDOWN_ORTEC")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_SHUTDOWN_SMART")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("DISABLE_HV").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_HV_ACTUAL")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(0, 0x03).as_str())
        );
        assert_eq!(
            client
                .send_ascii("SHOW_HV_TARGET")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some(format_d(3500, 0x03).as_str())
        );
    }

    #[tokio::test]
    async fn smoke_amp() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Amp & Shaping
        assert!(
            client
                .send_ascii("SET_GAIN_COARSE 4")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_COARSE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$C00004091")
        );
        assert!(
            client
                .send_ascii("SET_GAIN_CONVERSION 8192")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SET_LLD 20").await.unwrap().is_ok());
        assert!(client.send_ascii("SET_ULD 4000").await.unwrap().is_ok());
        assert!(client.send_ascii("SET_PZ 1234").await.unwrap().is_ok());
        assert!(client.send_ascii("START_PZ_AUTO").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_PZ").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_INPUT_NEGATIVE")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_INPUT_POLARITY")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$FNEG")
        );
        assert!(client.send_ascii("SHOW_BLRESTORE").await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn smoke_presets_and_stabilizer() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Presets & Stabilizer
        assert!(
            client
                .send_ascii("SET_LIVE_PRESET 500")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_TRUE_PRESET 600")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_INTEGRAL_PRESET 1000")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_PEAK_PRESET 200")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_LIVE_PRESET").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_TRUE_PRESET").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SHOW_INTEGRAL_PRESET")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_PEAK_PRESET").await.unwrap().is_ok());
        assert!(client.send_ascii("CLEAR_PRESETS").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("ENABLE_GAIN_STABILIZER")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_GAIN_STABILIZER")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$IT")
        );
        assert!(
            client
                .send_ascii("DISABLE_GAIN_STABILIZER")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("ENABLE_ZERO_STABILIZER")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("DISABLE_ZERO_STABILIZER")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_WINDOW_GAIN 1000 20")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_WINDOW_GAIN").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_WINDOW_ZERO 200 10")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_WINDOW_ZERO").await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn smoke_cooler() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Cooler / Telemetry / CRM 3 allowed on Detective-X
        assert!(
            client
                .send_ascii("SHOW_DETECTOR_TEMPERATURE")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SHOW_COOLER_STATUS")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SHOW_VMON_BINARY 10")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_VMON3").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_SETPOINT_COOLER 95")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_VOLTAGE_COOLER 7.5")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_CRM 3")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("CRM 00000000099")
        );
    }

    #[tokio::test]
    async fn smoke_nuclide_and_audio() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Nuclide / Audio
        assert!(client.send_ascii("ENABLE_NUCLIDE").await.unwrap().is_ok());
        assert_eq!(
            client
                .send_ascii("SHOW_NUCLIDE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("$IT")
        );
        assert!(client.send_ascii("DISABLE_NUCLIDE").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_ISOTOPE 0").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SHOW_REPORT_LINES")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(client.send_ascii("SHOW_REPORT 0").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SET_VOLUME_HEADPHONE 3")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_VOLUME_HEADPHONE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("HEAD_VOL 00000000003")
        );
        assert!(
            client
                .send_ascii("SET_VOLUME_SPEAKER 2")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_VOLUME_SPEAKER")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("SPEAKER_VOL 00000000002")
        );
        assert!(
            client
                .send_ascii("SET_CLICKER_SENSITIVITY 1")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_CLICKER_SENSITIVITY")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("CLICK_SENS 00000000001")
        );
    }

    #[tokio::test]
    async fn smoke_roi_insight_and_noops() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        assert!(client.send_ascii("SET_ROI 100 50").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_ROI").await.unwrap().is_ok());
        assert!(client.send_ascii("SHOW_NEXT_ROI").await.unwrap().is_ok());
        assert!(client.send_ascii("CLEAR_ROI 100 50").await.unwrap().is_ok());
        assert!(
            client
                .send_ascii("SHOW_THRESHOLD_AUTOMATIC")
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            client
                .send_ascii("SET_THRESHOLD_POSITIVE 2048")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_THRESHOLD_POSITIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("THR_POS 00000002048")
        );
        assert!(
            client
                .send_ascii("SET_THRESHOLD_NEGATIVE -512")
                .await
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            client
                .send_ascii("SHOW_THRESHOLD_NEGATIVE")
                .await
                .unwrap()
                .data
                .as_deref(),
            Some("THR_NEG -0000000512")
        );

        // Benign no-op compatibility commands
        for noop in [
            "SET_DEVICE 1",
            "SET_SEGMENT 1",
            "SET_DISPLAY 0",
            "SET_RADIX_BINARY",
            "ENABLE_TRIGGER_SPECTRUM",
            "DISABLE_TRIGGER_SPECTRUM",
        ] {
            let resp = client.send_ascii(noop).await.unwrap();
            assert!(resp.is_ok(), "{noop} failed");
            assert_eq!(resp.status, "%000000069", "{noop}");
        }
    }
}
