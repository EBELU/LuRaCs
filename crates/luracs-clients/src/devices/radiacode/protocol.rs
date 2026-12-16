//! Low-level `RadiaCode` binary protocol framing, virtual string I/O, and
//! spectrum/telemetry decoders.

use std::time::{Duration, Instant};

use crate::device_wrapper_base::{WrappedRealTimePackage, WrappedStatusPackage};
use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// USB Vendor ID for `RadiaCode` instruments (`STMicroelectronics`).
pub const VENDOR_ID: u16 = 0x0483;
/// USB Product ID for `RadiaCode` instruments.
pub const PRODUCT_ID: u16 = 0xF123;
/// USB interface index claimed for `RadiaCode` bulk I/O.
pub const USB_INTERFACE: u8 = 0;
/// USB bulk IN endpoint address.
pub const USB_IN_ENDPOINT: u8 = 0x81;
/// USB bulk OUT endpoint address.
pub const USB_OUT_ENDPOINT: u8 = 0x01;

/// BLE GATT characteristic UUID used for writing requests to `RadiaCode`.
pub const BLE_WRITE_UUID: uuid::Uuid = uuid::uuid!("e63215e6-7003-49d8-96b0-b024798fb901");
/// BLE GATT characteristic UUID used for receiving response notifications.
pub const BLE_NOTIFY_UUID: uuid::Uuid = uuid::uuid!("e63215e7-7003-49d8-96b0-b024798fb901");

/// Maximum allowed `RadiaCode` response payload length (`64 KiB`).
pub const MAX_PACKET_LEN: usize = 65_536;

/// Maximum allowed decoded spectrum channel count in `decode_counts_v1`.
const MAX_SPECTRUM_CHANNELS: usize = 4096;

/// `RadiaCode` binary command identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    /// Queries basic device status flags.
    GetStatus = 0x0005,
    /// Initializes host-device packet exchange parameters.
    SetExchange = 0x0007,
    /// Queries firmware version information.
    GetVersion = 0x000A,
    /// Queries the device serial number.
    GetSerial = 0x000B,
    /// Queries firmware image metadata.
    FwImageGetInfo = 0x0012,
    /// Queries firmware signature bytes.
    FwSignature = 0x0101,
    /// Reads hardware configuration bytes.
    RdHwConfig = 0x0807,
    /// Reads a virtual special-function register (SFR).
    RdVirtSfr = 0x0824,
    /// Writes a virtual special-function register (SFR).
    WrVirtSfr = 0x0825,
    /// Reads a [`VirtualString`] payload by identifier.
    RdVirtString = 0x0826,
    /// Writes a [`VirtualString`] payload by identifier.
    WrVirtString = 0x0827,
    /// Reads raw flash memory.
    RdFlash = 0x081C,
    /// Sets the device real-time clock.
    SetTime = 0x0A04,
}

/// `RadiaCode` Virtual String (VS) identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum VirtualString {
    /// Key-value device configuration text.
    Configuration = 0x0002,
    /// Firmware descriptor metadata.
    FwDescriptor = 0x0003,
    /// Device serial number string.
    SerialNumber = 0x0008,
    /// Text message buffer.
    TextMessage = 0x000F,
    /// Memory snapshot buffer.
    MemSnapshot = 0x00E0,
    /// Streaming real-time and rare-data telemetry records.
    DataBuf = 0x0100,
    /// Special-function register descriptor file.
    SfrFile = 0x0101,
    /// Current gamma-ray spectrum (write empty payload to reset).
    Spectrum = 0x0200,
    /// Quadratic energy calibration coefficients `[a0, a1, a2]`.
    EnergyCalib = 0x0202,
    /// Accumulated spectrum buffer.
    SpecAccum = 0x0205,
    /// Differential spectrum buffer.
    SpecDiff = 0x0206,
    /// Spectrum reset virtual string.
    SpecReset = 0x0207,
}

/// Encodes a request frame according to `RadiaCode` packet framing:
/// `[4-byte len] [2-byte cmd] [0x00] [0x80 | (seq % 32)] [args...]`.
#[must_use]
pub fn encode_request(cmd: u16, seq: u8, args: &[u8]) -> Vec<u8> {
    let payload_len = 4 + args.len();
    let mut req = Vec::with_capacity(4 + payload_len);
    req.extend_from_slice(&(payload_len as u32).to_le_bytes());
    req.extend_from_slice(&cmd.to_le_bytes());
    req.push(0x00);
    // NOTE: RadiaCode sequence byte sets bit 7 (0x80) and wraps modulo 32.
    req.push(0x80 | (seq % 32));
    req.extend_from_slice(args);
    req
}

/// Executes a synchronous request-response transaction over any [`DeviceLink`],
/// preserving trailing coalesced bytes in `rx_buf` across calls.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on transport failure or timeout, or
/// [`DeviceError::Protocol`] if the response exceeds [`MAX_PACKET_LEN`],
/// is shorter than the 4-byte header, or has a mismatched command/sequence byte.
///
/// # Panics
///
/// Does not panic in practice; slice lengths are checked before fixed-size
/// little-endian conversions.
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

    // INVARIANT: Clear `rx_buf` on timeout, link, or framing error so partial bytes
    // cannot desync subsequent transactions.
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
        return Err(DeviceError::Protocol(format!(
            "response too short: expected >= 4 header bytes, got {}",
            payload.len()
        )));
    }

    let resp_cmd = u16::from_le_bytes(payload[0..2].try_into().unwrap());
    let resp_seq = payload[3];

    if resp_cmd != cmd || resp_seq != expected_seq {
        return Err(DeviceError::Protocol(format!(
            "header mismatch: sent cmd=0x{cmd:04x} seq=0x{expected_seq:02x}, got cmd=0x{resp_cmd:04x} seq=0x{resp_seq:02x}"
        )));
    }

    Ok(payload[4..].to_vec())
}

/// Executes a synchronous request-response transaction over any [`DeviceLink`]
/// using a temporary receive buffer.
///
/// # Errors
///
/// Propagates any [`DeviceError`] from [`execute_transaction_buffered`].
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

/// Reads a [`VirtualString`] (`RD_VIRT_STRING`) using a persistent RX buffer.
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] if the device returns a non-`1` status
/// code, [`DeviceError::Protocol`] if the response is truncated or length
/// mismatches, or [`DeviceError::Link`] on transport failure.
///
/// # Panics
///
/// Does not panic in practice; header length (`>= 8` bytes) is checked first.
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
    if resp.len() < 8 {
        return Err(DeviceError::Protocol(format!(
            "RD_VIRT_STRING response too short: got {} bytes",
            resp.len()
        )));
    }

    let retcode = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    let flen = u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize;

    if retcode != 1 {
        return Err(DeviceError::Hardware(format!(
            "RD_VIRT_STRING for 0x{vs_id:04x} returned error code {retcode}"
        )));
    }

    let mut data = resp[8..].to_vec();
    // NOTE: Some firmware versions append a trailing NUL byte beyond the declared `flen`.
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

/// Reads a [`VirtualString`] (`RD_VIRT_STRING`) from the device.
///
/// # Errors
///
/// Propagates any [`DeviceError`] from [`read_virtual_string_buffered`].
pub async fn read_virtual_string(
    link: &dyn DeviceLink,
    seq: u8,
    vs_id: u32,
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    let mut rx_buf = Vec::new();
    read_virtual_string_buffered(link, &mut rx_buf, seq, vs_id, timeout).await
}

/// Writes `data` to a [`VirtualString`] (`WR_VIRT_STRING`) using a persistent
/// RX buffer.
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] if the device returns a non-`1` status
/// code, [`DeviceError::Protocol`] if the response omits the 4-byte return
/// code, or [`DeviceError::Link`] on transport failure.
///
/// # Panics
///
/// Does not panic in practice; response length (`>= 4` bytes) is checked first.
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

/// Writes `data` to a [`VirtualString`] (`WR_VIRT_STRING`) on the device.
///
/// # Errors
///
/// Propagates any [`DeviceError`] from [`write_virtual_string_buffered`].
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

/// Decoded `RadiaCode` spectrum payload from [`VirtualString::Spectrum`].
#[derive(Debug, Clone)]
pub struct DecodedSpectrum {
    /// Spectrum acquisition duration in seconds.
    pub duration_secs: u32,
    /// Constant energy calibration term `a0` (`keV`).
    pub a0: f32,
    /// Linear energy calibration term `a1` (`keV/ch`).
    pub a1: f32,
    /// Quadratic energy calibration term `a2` (`keV/ch^2`).
    pub a2: f32,
    /// Decoded per-channel counts.
    pub counts: Vec<u32>,
}

/// Decodes a [`VirtualString::Spectrum`] binary payload supporting format
/// version `0` (raw `u32` counts) and format version `1` (run-length encoded
/// deltas).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `data` is shorter than the 16-byte
/// header, `format_version` is unsupported, or v1 delta decoding encounters
/// unexpected EOF, overflow, or excessive channel counts.
///
/// # Panics
///
/// Does not panic in practice; header length (`>= 16` bytes) is checked first.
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

fn decode_counts_v0(mut data: &[u8]) -> Result<Vec<u32>, DeviceError> {
    let mut counts = Vec::with_capacity(data.len() / 4);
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

        // NOTE: v1 RLE header packs a 12-bit run length (bits 4..15) and 4-bit delta encoding width (bits 0..3).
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

/// Decodes a [`VirtualString::DataBuf`] payload, returning the latest
/// real-time and housekeeping status packages found in the buffer.
///
/// # Panics
///
/// Does not panic in practice; record lengths are bounds-checked before
/// fixed-size little-endian conversions.
#[must_use]
pub fn decode_data_buf(
    mut data: &[u8],
    now_timestamp: f64,
) -> (Option<WrappedRealTimePackage>, Option<WrappedStatusPackage>) {
    let mut latest_rt: Option<WrappedRealTimePackage> = None;
    let mut latest_status: Option<WrappedStatusPackage> = None;

    while data.len() >= 7 {
        let _seq = data[0];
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

            // NOTE: Firmware reports dose_rate in R/h (1 R/h ≈ 1e4 uSv/h) and relative errors in 0.1% units.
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
            let _flags = u16::from_le_bytes(data[12..14].try_into().unwrap());
            data = &data[14..];

            // NOTE: Temperature is encoded in 0.01 °C with a +20.00 °C (2000) offset; battery is in 0.01% units.
            let temp_c = (f64::from(temperature) - 2000.0) / 100.0;
            let battery_pct = (charge_level / 100).min(100) as u8;

            latest_status = Some(WrappedStatusPackage {
                battery: Some(battery_pct),
                temperature: temp_c,
                charging: false,
                total_dose: f64::from(dose),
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
        } else if eid == 0 && (gid == 2 || gid == 4 || gid == 5) {
            // DoseRateDB / UserData / ScheduleData: 16 bytes
            if data.len() < 16 {
                break;
            }
            data = &data[16..];
        } else if eid == 0 && gid == 6 {
            // AccelData: 6 bytes
            if data.len() < 6 {
                break;
            }
            data = &data[6..];
        } else if eid == 0 && gid == 7 {
            // Event: 4 bytes
            if data.len() < 4 {
                break;
            }
            data = &data[4..];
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
