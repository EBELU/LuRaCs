//! Low-level `RadiaCode` binary framing, Virtual String I/O, `DataBuf` and spectrum decoders.

use std::time::{Duration, Instant};

use crate::device_wrapper_base::{WrappedRealTimePackage, WrappedStatusPackage};
use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// BLE GATT notify characteristic UUID for `RadiaCode`.
pub const BLE_NOTIFY_UUID: uuid::Uuid = uuid::uuid!("e63215e7-7003-49d8-96b0-b024798fb901");
/// BLE GATT write characteristic UUID for `RadiaCode`.
pub const BLE_WRITE_UUID: uuid::Uuid = uuid::uuid!("e63215e6-7003-49d8-96b0-b024798fb901");
/// Maximum allowed `RadiaCode` response payload length (`64 KiB`).
pub const MAX_PACKET_LEN: usize = 65_536;
/// Maximum supported `RadiaCode` spectrum channel count.
pub const MAX_SPECTRUM_CHANNELS: usize = 4096;
/// USB Product ID for `RadiaCode`.
pub const PRODUCT_ID: u16 = 0xF123;
/// USB bulk IN endpoint for `RadiaCode`.
pub const USB_IN_ENDPOINT: u8 = 0x81;
/// USB interface number for `RadiaCode`.
pub const USB_INTERFACE: u8 = 0;
/// USB bulk OUT endpoint for `RadiaCode`.
pub const USB_OUT_ENDPOINT: u8 = 0x01;
/// USB Vendor ID for `RadiaCode` (`STMicroelectronics`).
pub const VENDOR_ID: u16 = 0x0483;

/// `RadiaCode` binary command identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    /// Queries device status (`GET_STATUS`).
    GetStatus = 0x0005,
    /// Initializes host/device packet exchange (`SET_EXCHANGE`).
    SetExchange = 0x0007,
    /// Queries firmware version (`GET_VERSION`).
    GetVersion = 0x000A,
    /// Queries hardware serial (`GET_SERIAL`).
    GetSerial = 0x000B,
    /// Queries firmware image metadata (`FW_IMAGE_GET_INFO`).
    FwImageGetInfo = 0x0012,
    /// Queries firmware signature (`FW_SIGNATURE`).
    FwSignature = 0x0101,
    /// Reads hardware configuration (`RD_HW_CONFIG`).
    RdHwConfig = 0x0807,
    /// Reads a virtual SFR register (`RD_VIRT_SFR`).
    RdVirtSfr = 0x0824,
    /// Writes a virtual SFR register (`WR_VIRT_SFR`).
    WrVirtSfr = 0x0825,
    /// Reads a Virtual String blob (`RD_VIRT_STRING`).
    RdVirtString = 0x0826,
    /// Writes a Virtual String blob (`WR_VIRT_STRING`).
    WrVirtString = 0x0827,
    /// Reads multiple virtual SFR registers in a single transaction (`RD_VIRT_SFR_BATCH`).
    RdVirtSfrBatch = 0x082A,
    /// Writes multiple virtual SFR registers in a single transaction (`WR_VIRT_SFR_BATCH`).
    WrVirtSfrBatch = 0x082B,
    /// Reads raw flash memory (`RD_FLASH`).
    RdFlash = 0x081C,
    /// Synchronizes the device real-time clock (`SET_TIME`).
    SetTime = 0x0A04,
}

/// Bitmask flags for [`Vsfr::SoundCtrl`] (`0x0520`) and [`Vsfr::VibroCtrl`] (`0x0530`).
pub mod ctrl_flags {
    /// Sound/vibration feedback on physical button presses (`1 << 0`).
    pub const BUTTONS: u32 = 1 << 0;
    /// Particle click ticks (`1 << 1`; valid for [`super::Vsfr::SoundCtrl`] ONLY — rejected by [`super::Vsfr::VibroCtrl`]).
    pub const CLICKS: u32 = 1 << 1;
    /// Dose-rate, accumulated-dose, and out-of-scale alarm bits (`bits 2..=7`).
    pub const ALARMS: u32 = 0xFC;
}

/// `RadiaCode` Virtual Special-Function Register (`VSFR`) identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Vsfr {
    /// Device UI language (`0` = Russian, `1` = English).
    DeviceLang = 0x0502,
    /// Device power state (`1` = on, `0` = power off).
    DeviceOn = 0x0503,
    /// Device session time reset register (`DEVICE_TIME`, written with `0` on connect).
    DeviceTime = 0x0504,
    /// Display brightness level (`0..=9`).
    DispBrt = 0x0511,
    /// Display auto-off timeout (`0` = 5 s, `1` = 10 s, `2` = 15 s, `3` = 30 s).
    DispOffTime = 0x0513,
    /// Display orientation (`0` = Auto, `1` = Right, `2` = Left).
    DispDir = 0x0515,
    /// Sound event bitmask (`u16`, see [`ctrl_flags`]).
    SoundCtrl = 0x0520,
    /// Master sound enable (`bool`).
    SoundOn = 0x0522,
    /// Vibration event bitmask (`u8`, see [`ctrl_flags`]; `CLICKS` unsupported).
    VibroCtrl = 0x0530,
    /// Master vibration enable (`bool`).
    VibroOn = 0x0531,
    /// Status LEDs master enable (`bool`).
    LedsOn = 0x0545,
    /// One-shot locator beep/vibration trigger (`write 1`).
    PlaySignal = 0x05E1,
    /// Level-1 dose-rate alarm threshold in `uR/h` (`1 uSv/h = 100 uR/h`).
    DrLev1UrH = 0x8000,
    /// Level-2 dose-rate alarm threshold in `uR/h` (`1 uSv/h = 100 uR/h`).
    DrLev2UrH = 0x8001,
    /// On-device dose display unit (`true` = `Sv`, `false` = `R`).
    DsUnits = 0x8004,
    /// One-shot accumulated-dose reset trigger (`empty payload`).
    DoseReset = 0x8007,
    /// Level-1 count-rate alarm threshold in `counts / 10 s` (`1 CPS = 10 cp10s`).
    CrLev1Cp10s = 0x8008,
    /// Level-2 count-rate alarm threshold in `counts / 10 s` (`1 CPS = 10 cp10s`).
    CrLev2Cp10s = 0x8009,
    /// Display dose rate in `nSv/h` instead of `uSv/h` (`bool`).
    UseNsvH = 0x800C,
    /// On-device count-rate display unit (`false` = `CPS`, `true` = `CPM`).
    CrUnits = 0x8013,
    /// Level-1 accumulated-dose alarm threshold in `uR` (`1 uSv = 100 uR`).
    DsLev1Ur = 0x8014,
    /// Level-2 accumulated-dose alarm threshold in `uR` (`1 uSv = 100 uR`).
    DsLev2Ur = 0x8015,
    /// Live internal temperature in degrees Celsius (`TEMP_degC`, IEEE-754 `f32`).
    TempDegC = 0x8024,
}

/// Decoded `VirtualString::Spectrum` header and per-channel counts.
#[derive(Debug, Clone)]
pub struct DecodedSpectrum {
    /// Accumulated spectrum duration in seconds (`s`).
    pub duration_secs: u32,
    /// Constant energy calibration term `a0` (`keV`).
    pub a0: f32,
    /// Linear energy calibration term `a1` (`keV/ch`).
    pub a1: f32,
    /// Quadratic energy calibration term `a2` (`keV/ch^2`).
    pub a2: f32,
    /// Per-channel gamma counts.
    pub counts: Vec<u32>,
}

/// `RadiaCode` Virtual String (VS) identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum VirtualString {
    /// Device configuration text (`SpecFormatVersion=...`, etc.).
    Configuration = 0x0002,
    /// Firmware descriptor string.
    FwDescriptor = 0x0003,
    /// Hardware serial number string.
    SerialNumber = 0x0008,
    /// Display text message.
    TextMessage = 0x000F,
    /// Memory snapshot blob.
    MemSnapshot = 0x00E0,
    /// Real-time and status telemetry ring buffer (`DATA_BUF`).
    DataBuf = 0x0100,
    /// Special Function Register file.
    SfrFile = 0x0101,
    /// Active gamma-ray spectrum (`SPECTRUM`).
    Spectrum = 0x0200,
    /// Energy calibration polynomial (`a0`, `a1`, `a2` as LE `f32`).
    EnergyCalib = 0x0202,
    /// Accumulated spectrum.
    SpecAccum = 0x0205,
    /// Differential spectrum.
    SpecDiff = 0x0206,
    /// Spectrum reset virtual string.
    SpecReset = 0x0207,
}

fn decode_counts_v0(mut data: &[u8]) -> Result<Vec<u32>, DeviceError> {
    if !data.len().is_multiple_of(4) {
        return Err(DeviceError::Protocol(format!(
            "v0 spectrum byte length {} is not a multiple of 4",
            data.len()
        )));
    }
    let num_channels = data.len() / 4;
    if num_channels > MAX_SPECTRUM_CHANNELS {
        return Err(DeviceError::Protocol(format!(
            "v0 spectrum channel count {num_channels} exceeds maximum ({MAX_SPECTRUM_CHANNELS})"
        )));
    }
    let mut counts = Vec::with_capacity(num_channels);
    while data.len() >= 4 {
        counts.push(u32::from_le_bytes(data[0..4].try_into().unwrap()));
        data = &data[4..];
    }
    Ok(counts)
}

fn decode_counts_v1(mut data: &[u8]) -> Result<Vec<u32>, DeviceError> {
    let mut counts = Vec::new();
    let mut last: i32 = 0;

    while data.len() >= 2 {
        let u16_val = u16::from_le_bytes(data[0..2].try_into().unwrap());
        data = &data[2..];

        let cnt = ((u16_val >> 4) & 0x0FFF) as usize;
        let vlen = u16_val & 0x0F;

        if counts.len().saturating_add(cnt) > MAX_SPECTRUM_CHANNELS {
            return Err(DeviceError::Protocol(format!(
                "v1 spectrum channel count exceeds maximum ({MAX_SPECTRUM_CHANNELS})"
            )));
        }

        for _ in 0..cnt {
            let v = match vlen {
                0 => 0,
                1 => {
                    if data.is_empty() {
                        return Err(DeviceError::Protocol(
                            "unexpected EOF in v1 spectrum (vlen 1)".into(),
                        ));
                    }
                    let val = i32::from(data[0]);
                    data = &data[1..];
                    val
                }
                2 => {
                    if data.is_empty() {
                        return Err(DeviceError::Protocol(
                            "unexpected EOF in v1 spectrum (vlen 2)".into(),
                        ));
                    }
                    let delta = i32::from(data[0] as i8);
                    data = &data[1..];
                    last.checked_add(delta).ok_or_else(|| {
                        DeviceError::Protocol("v1 spectrum delta overflow (vlen 2)".into())
                    })?
                }
                3 => {
                    if data.len() < 2 {
                        return Err(DeviceError::Protocol(
                            "unexpected EOF in v1 spectrum (vlen 3)".into(),
                        ));
                    }
                    let delta = i32::from(i16::from_le_bytes(data[0..2].try_into().unwrap()));
                    data = &data[2..];
                    last.checked_add(delta).ok_or_else(|| {
                        DeviceError::Protocol("v1 spectrum delta overflow (vlen 3)".into())
                    })?
                }
                4 => {
                    if data.len() < 3 {
                        return Err(DeviceError::Protocol(
                            "unexpected EOF in v1 spectrum (vlen 4)".into(),
                        ));
                    }
                    let a = i32::from(data[0]);
                    let b = i32::from(data[1]);
                    let c = i32::from(data[2] as i8); // sign-extended 24-bit
                    data = &data[3..];
                    let delta = (c << 16) | (b << 8) | a;
                    last.checked_add(delta).ok_or_else(|| {
                        DeviceError::Protocol("v1 spectrum delta overflow (vlen 4)".into())
                    })?
                }
                5 => {
                    if data.len() < 4 {
                        return Err(DeviceError::Protocol(
                            "unexpected EOF in v1 spectrum (vlen 5)".into(),
                        ));
                    }
                    let delta = i32::from_le_bytes(data[0..4].try_into().unwrap());
                    data = &data[4..];
                    last.checked_add(delta).ok_or_else(|| {
                        DeviceError::Protocol("v1 spectrum delta overflow (vlen 5)".into())
                    })?
                }
                other => {
                    return Err(DeviceError::Protocol(format!(
                        "unsupported vlen={other} in spectrum v1 compression"
                    )));
                }
            };
            last = v;
            counts.push(v.max(0) as u32);
        }
    }

    Ok(counts)
}

const fn min_data_buf_payload_len(eid: u8, gid: u8) -> Option<usize> {
    match (eid, gid) {
        (0, 0) => Some(15),
        (0, 1) => Some(8),
        (0, 2 | 5) => Some(16),
        (0, 3) => Some(14),
        (0, 4 | 6 | 8 | 9) | (1, 1..=3) => Some(6),
        (0, 7) => Some(4),
        _ => None,
    }
}

fn looks_like_next_data_buf_record(rem: &[u8], next_seq: u8) -> bool {
    if rem.is_empty() {
        return true;
    }
    if rem.len() < 7 || rem[0] != next_seq {
        return false;
    }
    min_data_buf_payload_len(rem[1], rem[2]).is_some_and(|min_len| rem.len() >= 7 + min_len)
}

/// Decodes a [`VirtualString::DataBuf`] payload, returning the latest real-time and status records.
///
/// # Panics
///
/// Cannot panic in practice because slice lengths are bounds-checked before every fixed-size conversion.
#[must_use]
pub fn decode_data_buf(
    mut data: &[u8],
    now_timestamp: f64,
) -> (Option<WrappedRealTimePackage>, Option<WrappedStatusPackage>) {
    let mut latest_rt: Option<WrappedRealTimePackage> = None;
    let mut latest_status: Option<WrappedStatusPackage> = None;
    let mut expected_seq: Option<u8> = None;

    while data.len() >= 7 {
        let seq = data[0];
        if let Some(exp) = expected_seq
            && seq != exp
        {
            break;
        }
        let next_seq = seq.wrapping_add(1);
        expected_seq = Some(next_seq);

        let eid = data[1];
        let gid = data[2];
        let ts_offset_10ms = i32::from_le_bytes(data[3..7].try_into().unwrap());
        data = &data[7..];

        let ts = f64::mul_add(f64::from(ts_offset_10ms), 0.010, now_timestamp);

        if eid == 0 && gid == 0 {
            // RealTimeData: count_rate (f32), dose_rate (f32), count_rate_err (u16), dose_rate_err (u16), flags (u16), rt_flags (u8) = 15 bytes
            if data.len() < 15 {
                break;
            }
            let count_rate = f32::from_le_bytes(data[0..4].try_into().unwrap());
            let dose_rate = f32::from_le_bytes(data[4..8].try_into().unwrap());
            let count_rate_err = u16::from_le_bytes(data[8..10].try_into().unwrap());
            let dose_rate_err = u16::from_le_bytes(data[10..12].try_into().unwrap());
            let _flags = u16::from_le_bytes(data[12..14].try_into().unwrap());
            let _rt_flags = data[14];
            data = &data[15..];

            // NOTE: RadiaCode reports `dose_rate` in `cSv/h` (10^4 uSv/h) and errors in 0.1% units.
            latest_rt = Some(WrappedRealTimePackage {
                cps: f64::from(count_rate),
                dr: f64::from(dose_rate) * 1e4,
                cps_error: f64::from(count_rate_err) / 10.0,
                dr_error: f64::from(dose_rate_err) / 10.0,
                dead_time: f64::NAN,
                timestamp: ts,
            });
        } else if eid == 0 && gid == 3 {
            // RareData: duration (u32), dose (f32), temperature (u16), charge_level (u16), flags (u16) = 14 bytes
            if data.len() < 14 {
                break;
            }
            let duration = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let dose = f32::from_le_bytes(data[4..8].try_into().unwrap());
            let temperature = u16::from_le_bytes(data[8..10].try_into().unwrap());
            let charge_level = u16::from_le_bytes(data[10..12].try_into().unwrap());
            let flags = u16::from_le_bytes(data[12..14].try_into().unwrap());
            data = &data[14..];

            let temp_c = (f64::from(temperature) - 2000.0) / 100.0;
            let battery_pct = (charge_level / 100).min(100) as u8;
            let charging = (flags & 0x2000) != 0;

            // NOTE: RadiaCode reports `RareData.dose` in `cSv` (10^4 uSv), matching `dose_rate` in `cSv/h`.
            latest_status = Some(WrappedStatusPackage {
                battery: Some(battery_pct),
                temperature: temp_c,
                charging,
                total_dose: f64::from(dose) * 1e4,
                total_uptime: f64::from(duration),
                timestamp: ts,
                ..Default::default()
            });
        } else if eid == 0 && gid == 1 {
            // RawData: 8 bytes
            if data.len() < 8 {
                break;
            }
            data = &data[8..];
        } else if eid == 0 && (gid == 2 || gid == 5) {
            // DoseRateDB / ScheduleData: 16 bytes
            if data.len() < 16 {
                break;
            }
            data = &data[16..];
        } else if eid == 0 && gid == 4 {
            // Newer firmware (`RC-110`, `RC-410`) emits 6-byte `DoseCounter` (`<IH`);
            // older firmware emitted 16-byte `GRP_UserData` (`<IffHH`).
            // Since minimum record length is 11 bytes (`7 + 4`), `16 - 6 == 10 < 11` makes
            // next-record `seq` + header disambiguation exact both mid-buffer and at EOF.
            if data.len() < 6 {
                break;
            }
            let valid_6 = looks_like_next_data_buf_record(&data[6..], next_seq);
            let valid_16 =
                data.len() >= 16 && looks_like_next_data_buf_record(&data[16..], next_seq);
            let skip = if valid_16 && !valid_6 {
                16
            } else if valid_6 || data.len() < 16 {
                6
            } else {
                16
            };
            if data.len() < skip {
                break;
            }
            data = &data[skip..];
        } else if eid == 0 && gid == 6 {
            // AccelData: 6 bytes
            if data.len() < 6 {
                break;
            }
            data = &data[6..];
        } else if eid == 0 && gid == 7 {
            // Plain `GRP_Event` is 4 bytes (`<BBH`: event, param1, flags); alarm/off-scale
            // events (`EventId` 9..=14, 20..=22) on newer firmware carry 6 extra bytes (`<fH` rate + err = 10B).
            if data.len() < 4 {
                break;
            }
            let is_rate_alarm = matches!(data[0], 9..=14 | 20..=22);
            let valid_4 = looks_like_next_data_buf_record(&data[4..], next_seq);
            let valid_10 =
                data.len() >= 10 && looks_like_next_data_buf_record(&data[10..], next_seq);
            let skip = if valid_10 && (!valid_4 || is_rate_alarm) {
                10
            } else if valid_4 {
                4
            } else if is_rate_alarm && data.len() >= 10 {
                10
            } else {
                4
            };
            data = &data[skip..];
        } else if eid == 0 && (gid == 8 || gid == 9) {
            // RawCountRate / RawDoseRate: 6 bytes
            if data.len() < 6 {
                break;
            }
            data = &data[6..];
        } else if eid == 1 && (gid == 1 || gid == 2 || gid == 3) {
            // Variable samples: samples_num (u16), smpl_time_ms (u32)
            if data.len() < 6 {
                break;
            }
            let samples = u16::from_le_bytes(data[0..2].try_into().unwrap()) as usize;
            let sample_size = match gid {
                1 => 8,
                2 => 16,
                3 => 14,
                _ => break,
            };
            let total_skip = 6 + samples * sample_size;
            if data.len() < total_skip {
                break;
            }
            data = &data[total_skip..];
        } else {
            // Unknown record type - safely stop parsing
            break;
        }
    }

    (latest_rt, latest_status)
}

/// Decodes a [`VirtualString::Spectrum`] binary payload (format version `0` raw `u32`, or `1` RLE deltas).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `data` is shorter than the 16-byte header,
/// `format_version` is unsupported, or compressed delta decoding overflows/truncates.
///
/// # Panics
///
/// Cannot panic in practice because `data.len() >= 16` is checked before indexing header slices.
pub fn decode_spectrum(data: &[u8], format_version: u32) -> Result<DecodedSpectrum, DeviceError> {
    if data.len() < 16 {
        return Err(DeviceError::Protocol(format!(
            "spectrum data too short: got {} bytes, minimum header is 16",
            data.len()
        )));
    }

    let duration_secs = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let a0 = f32::from_le_bytes(data[4..8].try_into().unwrap());
    let a1 = f32::from_le_bytes(data[8..12].try_into().unwrap());
    let a2 = f32::from_le_bytes(data[12..16].try_into().unwrap());

    let payload = &data[16..];
    let counts = match format_version {
        0 => decode_counts_v0(payload)?,
        1 => decode_counts_v1(payload)?,
        other => {
            return Err(DeviceError::Protocol(format!(
                "unsupported spectrum format version {other}"
            )));
        }
    };

    Ok(DecodedSpectrum {
        duration_secs,
        a0,
        a1,
        a2,
        counts,
    })
}

/// Encodes a `RadiaCode` request frame (`[len: u32 LE][cmd: u16 LE][0x00][0x80 | (seq % 32)][args...]`).
#[must_use]
pub fn encode_request(cmd: u16, seq: u8, args: &[u8]) -> Vec<u8> {
    let payload_len = 4 + args.len();
    let mut req = Vec::with_capacity(4 + payload_len);
    req.extend_from_slice(&(payload_len as u32).to_le_bytes());
    req.extend_from_slice(&cmd.to_le_bytes());
    req.push(0x00);
    req.push(0x80 | (seq % 32));
    req.extend_from_slice(args);
    req
}

/// Executes a request-response transaction over any [`DeviceLink`] with a fresh RX buffer.
///
/// # Errors
///
/// Propagates any transport, timeout, or framing error from [`execute_transaction_buffered`].
pub async fn execute_transaction(
    link: &dyn DeviceLink,
    cmd: u16,
    seq: u8,
    args: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    let mut rx_buf = Vec::new();
    execute_transaction_buffered(link, &mut rx_buf, cmd, seq, args, timeout).await
}

/// Executes a request-response transaction over any [`DeviceLink`], preserving trailing
/// coalesced bytes in `rx_buf` across calls.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on send/recv failure or timeout, or [`DeviceError::Protocol`]
/// if the framed length exceeds [`MAX_PACKET_LEN`], the header is truncated, or `cmd`/`seq` mismatches.
///
/// # Panics
///
/// Cannot panic in practice because slice lengths are checked before every fixed-size conversion.
pub async fn execute_transaction_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    cmd: u16,
    seq: u8,
    args: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    let req = encode_request(cmd, seq, args);
    link.send(&req).await?;

    let expected_seq = 0x80 | (seq % 32);
    let start = Instant::now();

    loop {
        // Read until we have the 4-byte length prefix
        let resp_len = loop {
            if rx_buf.len() >= 4 {
                let len = u32::from_le_bytes(rx_buf[0..4].try_into().unwrap()) as usize;
                break len;
            }
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                rx_buf.clear();
                return Err(DeviceError::Link(LinkError::Timeout(timeout)));
            }
            let chunk = match link.recv(timeout.saturating_sub(elapsed)).await {
                Ok(chunk) => chunk,
                Err(err) => {
                    rx_buf.clear();
                    return Err(DeviceError::Link(err));
                }
            };
            if chunk.is_empty() {
                tokio::time::sleep(Duration::from_millis(2)).await;
                continue;
            }
            rx_buf.extend_from_slice(&chunk);
        };

        if resp_len > MAX_PACKET_LEN {
            rx_buf.clear();
            return Err(DeviceError::Protocol(format!(
                "response length {resp_len} exceeds MAX_PACKET_LEN ({MAX_PACKET_LEN})"
            )));
        }
        let Some(total_len) = 4usize.checked_add(resp_len) else {
            rx_buf.clear();
            return Err(DeviceError::Protocol(format!(
                "response length {resp_len} overflowed framing length"
            )));
        };

        // Read remaining bytes of the packet
        while rx_buf.len() < total_len {
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                rx_buf.clear();
                return Err(DeviceError::Link(LinkError::Timeout(timeout)));
            }
            let chunk = match link.recv(timeout.saturating_sub(elapsed)).await {
                Ok(chunk) => chunk,
                Err(err) => {
                    rx_buf.clear();
                    return Err(DeviceError::Link(err));
                }
            };
            if chunk.is_empty() {
                tokio::time::sleep(Duration::from_millis(2)).await;
                continue;
            }
            rx_buf.extend_from_slice(&chunk);
        }

        let frame: Vec<u8> = rx_buf.drain(..total_len).collect();
        let payload = &frame[4..];
        if payload.len() < 4 {
            rx_buf.clear();
            return Err(DeviceError::Protocol(format!(
                "response too short: expected >= 4 header bytes, got {}",
                payload.len()
            )));
        }

        let resp_cmd = u16::from_le_bytes(payload[0..2].try_into().unwrap());
        let resp_reserved = payload[2];
        let resp_seq = payload[3];

        if resp_cmd == cmd && resp_seq == expected_seq {
            return Ok(payload[4..].to_vec());
        }

        // Valid late response frame from a previously timed-out transaction (`0x80..=0x9F`
        // sequence byte with reserved byte `0x00`): discard it and continue reading our reply
        // so one slow BLE notification burst does not cause permanent off-by-one desync.
        if (resp_seq & 0xE0) == 0x80 && resp_reserved == 0x00 {
            tracing::warn!(
                expected_cmd = format_args!("0x{cmd:04x}"),
                expected_seq = format_args!("0x{expected_seq:02x}"),
                got_cmd = format_args!("0x{resp_cmd:04x}"),
                got_seq = format_args!("0x{resp_seq:02x}"),
                "Skipping stale RadiaCode response frame from earlier timed-out request"
            );
            continue;
        }

        rx_buf.clear();
        return Err(DeviceError::Protocol(format!(
            "header mismatch: sent cmd=0x{cmd:04x} seq=0x{expected_seq:02x}, got cmd=0x{resp_cmd:04x} seq=0x{resp_seq:02x}"
        )));
    }
}

/// Reads a Virtual String (`RD_VIRT_STRING`) from the device using a temporary RX buffer.
///
/// # Errors
///
/// Propagates any transport, protocol, or hardware error from [`read_virtual_string_buffered`].
pub async fn read_virtual_string(
    link: &dyn DeviceLink,
    seq: u8,
    vs_id: u32,
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    let mut rx_buf = Vec::new();
    read_virtual_string_buffered(link, &mut rx_buf, seq, vs_id, timeout).await
}

/// Reads a Virtual String (`RD_VIRT_STRING`) using a persistent RX buffer.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on transport failure, [`DeviceError::Hardware`] if the
/// firmware returns a retcode other than `1`, or [`DeviceError::Protocol`] if the response
/// is truncated or its payload length disagrees with the declared length.
///
/// # Panics
///
/// Cannot panic in practice because `resp.len() >= 8` is verified before indexing.
pub async fn read_virtual_string_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    vs_id: u32,
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    let args = vs_id.to_le_bytes();
    let resp = execute_transaction_buffered(
        link,
        rx_buf,
        Command::RdVirtString as u16,
        seq,
        &args,
        timeout,
    )
    .await?;
    if resp.len() < 4 {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_STRING response too short: got {} bytes",
            resp.len()
        )));
    }

    // NOTE: When RadiaCode firmware rejects an unsupported Virtual String (e.g. `Spectrum` 0x0200
    // on a dosimeter-only RadiaCode Zero / RC-410), it returns ONLY the 4-byte non-1 `retcode`
    // without the 4-byte `flen` field. Check `retcode != 1` BEFORE requiring 8 bytes!
    let retcode = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    if retcode != 1 {
        return Err(DeviceError::Hardware(format!(
            "RD_VIRT_STRING for 0x{vs_id:04x} returned error code {retcode}"
        )));
    }

    if resp.len() < 8 {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_STRING success response missing length field: got {} bytes",
            resp.len()
        )));
    }
    let flen = u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize;

    let mut data = resp[8..].to_vec();
    // NOTE: Firmware quirk — some Virtual Strings include an extra trailing NUL byte beyond `flen`.
    if data.len() == flen + 1 && data.last() == Some(&0) {
        data.pop();
    }

    if data.len() != flen {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_STRING length mismatch for 0x{vs_id:04x}: declared {flen}, got {}",
            data.len()
        )));
    }

    Ok(data)
}

/// Writes `data` to a Virtual String (`WR_VIRT_STRING`) using a temporary RX buffer.
///
/// # Errors
///
/// Propagates any transport, protocol, or hardware error from [`write_virtual_string_buffered`].
pub async fn write_virtual_string(
    link: &dyn DeviceLink,
    seq: u8,
    vs_id: u32,
    data: &[u8],
    timeout: Duration,
) -> Result<(), DeviceError> {
    let mut rx_buf = Vec::new();
    write_virtual_string_buffered(link, &mut rx_buf, seq, vs_id, data, timeout).await
}

/// Writes `data` to a Virtual String (`WR_VIRT_STRING`) using a persistent RX buffer.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on transport failure, [`DeviceError::Protocol`] if the
/// response is missing the 4-byte retcode, or [`DeviceError::Hardware`] if `retcode != 1`.
///
/// # Panics
///
/// Cannot panic in practice because `resp.len() >= 4` is verified before indexing.
pub async fn write_virtual_string_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    vs_id: u32,
    data: &[u8],
    timeout: Duration,
) -> Result<(), DeviceError> {
    let mut args = Vec::with_capacity(8 + data.len());
    args.extend_from_slice(&vs_id.to_le_bytes());
    args.extend_from_slice(&(data.len() as u32).to_le_bytes());
    args.extend_from_slice(data);

    let resp = execute_transaction_buffered(
        link,
        rx_buf,
        Command::WrVirtString as u16,
        seq,
        &args,
        timeout,
    )
    .await?;
    if resp.len() < 4 {
        return Err(DeviceError::Protocol(
            "WR_VIRT_STRING response missing retcode".into(),
        ));
    }

    let retcode = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    if retcode != 1 {
        return Err(DeviceError::Hardware(format!(
            "WR_VIRT_STRING for 0x{vs_id:04x} returned error code {retcode}"
        )));
    }

    Ok(())
}

/// Encodes the request payload for [`Command::RdVirtSfrBatch`] (`0x082A`): `<u32 count><count * u32 ids>`.
#[must_use]
pub fn encode_vsfr_batch_read(ids: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + ids.len() * 4);
    out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for &id in ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
    out
}

/// Decodes a [`Command::RdVirtSfrBatch`] (`0x082A`) response body (`<u32 valid_mask><words...>`).
///
/// Handles both firmware batch-response layouts unambiguously via payload byte length:
/// - **Dense layout** (`4 + count * 4` bytes): firmware emits `count` 32-bit slots in request order
///   even when some bits in `valid_mask` are `0` (placeholder words in `0`-bit slots are ignored and
///   yield `None` without shifting subsequent registers).
/// - **Sparse layout** (`4 + popcount(valid_mask) * 4` bytes): firmware transmits `u32` words only
///   for bits that are `1` in `valid_mask`.
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `count > 32` or `payload` is shorter than `4 + 4 * k` bytes.
///
/// # Panics
///
/// Cannot panic in practice because `payload.len()` is checked before every 4-byte conversion.
pub fn decode_vsfr_batch_read(
    payload: &[u8],
    count: usize,
) -> Result<Vec<Option<u32>>, DeviceError> {
    if count > 32 {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_SFR_BATCH count {count} exceeds 32-bit validity mask"
        )));
    }
    if payload.len() < 4 {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_SFR_BATCH response too short for validity mask: got {} bytes",
            payload.len()
        )));
    }
    let valid_mask = u32::from_le_bytes(payload[0..4].try_into().unwrap());
    let mut n_valid = 0usize;
    for i in 0..count {
        if ((valid_mask >> i) & 1) != 0 {
            n_valid += 1;
        }
    }
    let sparse_len = 4 + n_valid * 4;
    let dense_len = 4 + count * 4;
    if payload.len() < sparse_len {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_SFR_BATCH response too short: got {} bytes, need {sparse_len} for mask 0x{valid_mask:08x}",
            payload.len()
        )));
    }

    let mut out = vec![None; count];
    if n_valid < count && payload.len() >= dense_len {
        for (i, slot) in out.iter_mut().enumerate() {
            if ((valid_mask >> i) & 1) != 0 {
                let off = 4 + i * 4;
                *slot = Some(u32::from_le_bytes(payload[off..off + 4].try_into().unwrap()));
            }
        }
    } else {
        let mut word_idx = 0usize;
        for (i, slot) in out.iter_mut().enumerate() {
            if ((valid_mask >> i) & 1) != 0 {
                let off = 4 + word_idx * 4;
                *slot = Some(u32::from_le_bytes(payload[off..off + 4].try_into().unwrap()));
                word_idx += 1;
            }
        }
    }
    Ok(out)
}

/// Reads up to 32 `VSFR` registers in a single [`Command::RdVirtSfrBatch`] (`0x082A`) transaction.
///
/// # Errors
///
/// Propagates transport errors from [`execute_transaction_buffered`] and framing errors from [`decode_vsfr_batch_read`].
pub async fn read_vsfr_batch_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    ids: &[u32],
    timeout: Duration,
) -> Result<Vec<Option<u32>>, DeviceError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let args = encode_vsfr_batch_read(ids);
    let resp = execute_transaction_buffered(
        link,
        rx_buf,
        Command::RdVirtSfrBatch as u16,
        seq,
        &args,
        timeout,
    )
    .await?;
    decode_vsfr_batch_read(&resp, ids.len())
}

/// Writes raw bytes to a `VSFR` register via [`Command::WrVirtSfr`] (`0x0825`) using a persistent RX buffer.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on transport failure, [`DeviceError::Protocol`] if the 4-byte
/// `retcode` is missing, or [`DeviceError::Hardware`] if `retcode != 1`.
///
/// # Panics
///
/// Cannot panic in practice because `resp.len() >= 4` is checked before indexing.
pub async fn write_vsfr_raw_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    vsfr_id: u32,
    value_bytes: &[u8],
    timeout: Duration,
) -> Result<(), DeviceError> {
    let mut args = Vec::with_capacity(4 + value_bytes.len());
    args.extend_from_slice(&vsfr_id.to_le_bytes());
    args.extend_from_slice(value_bytes);
    let resp = execute_transaction_buffered(
        link,
        rx_buf,
        Command::WrVirtSfr as u16,
        seq,
        &args,
        timeout,
    )
    .await?;
    if resp.len() < 4 {
        return Err(DeviceError::Protocol(
            "WR_VIRT_SFR response missing retcode".into(),
        ));
    }
    let retcode = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    if retcode != 1 {
        return Err(DeviceError::Hardware(format!(
            "WR_VIRT_SFR for 0x{vsfr_id:04x} returned error code {retcode}"
        )));
    }
    Ok(())
}

/// Writes a 32-bit unsigned value to a `VSFR` register via [`Command::WrVirtSfr`] (`0x0825`).
///
/// # Errors
///
/// Propagates any transport, protocol, or hardware error from [`write_vsfr_raw_buffered`].
pub async fn write_vsfr_u32_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    vsfr_id: u32,
    value: u32,
    timeout: Duration,
) -> Result<(), DeviceError> {
    write_vsfr_raw_buffered(link, rx_buf, seq, vsfr_id, &value.to_le_bytes(), timeout).await
}

/// Encodes the request payload for [`Command::WrVirtSfrBatch`] (`0x082B`):
/// `<u32 count><count * u32 ids><count * u32 values>`.
#[must_use]
pub fn encode_vsfr_batch_write(pairs: &[(u32, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + pairs.len() * 8);
    out.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    for &(id, _) in pairs {
        out.extend_from_slice(&id.to_le_bytes());
    }
    for &(_, val) in pairs {
        out.extend_from_slice(&val.to_le_bytes());
    }
    out
}

/// Writes up to 32 `(vsfr_id, value)` pairs in one [`Command::WrVirtSfrBatch`] (`0x082B`) transaction.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on transport failure, [`DeviceError::Protocol`] if `pairs.len() > 32`
/// or the 4-byte validity mask is missing, or [`DeviceError::Hardware`] if the returned `valid_mask`
/// does not confirm every requested register write.
///
/// # Panics
///
/// Cannot panic in practice because `resp.len() >= 4` is checked before indexing.
pub async fn write_vsfr_batch_buffered(
    link: &dyn DeviceLink,
    rx_buf: &mut Vec<u8>,
    seq: u8,
    pairs: &[(u32, u32)],
    timeout: Duration,
) -> Result<(), DeviceError> {
    if pairs.is_empty() {
        return Ok(());
    }
    if pairs.len() > 32 {
        return Err(DeviceError::Protocol(format!(
            "WR_VIRT_SFR_BATCH count {} exceeds 32-bit validity mask",
            pairs.len()
        )));
    }
    let args = encode_vsfr_batch_write(pairs);
    let resp = execute_transaction_buffered(
        link,
        rx_buf,
        Command::WrVirtSfrBatch as u16,
        seq,
        &args,
        timeout,
    )
    .await?;
    if resp.len() < 4 {
        return Err(DeviceError::Protocol(
            "WR_VIRT_SFR_BATCH response missing validity mask".into(),
        ));
    }
    let valid_mask = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    let expected = if pairs.len() == 32 {
        u32::MAX
    } else {
        (1u32 << pairs.len()) - 1
    };
    if valid_mask != expected {
        return Err(DeviceError::Hardware(format!(
            "WR_VIRT_SFR_BATCH partial/rejected write: got mask 0x{valid_mask:08x}, expected 0x{expected:08x}"
        )));
    }
    Ok(())
}
