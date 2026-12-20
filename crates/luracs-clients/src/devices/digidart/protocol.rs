//! Low-level ORTEC `digiDART` USB protocol framing, opcodes, and command helpers.

use std::time::{Duration, Instant};

use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// Supported discrete amplifier coarse-gain multipliers on ORTEC `digiDART`.
pub const COARSE_GAIN_OPTIONS: [u32; 6] = [1, 2, 4, 8, 16, 32];
/// Supported discrete MCA conversion-gain channel counts on ORTEC `digiDART`.
pub const CONV_GAIN_OPTIONS: [u32; 7] = [256, 512, 1024, 2048, 4096, 8192, 16_384];
/// Default conversion-gain channel count assumed before querying the instrument.
pub const DEFAULT_CHANNELS: usize = 8192;
/// USB bulk IN endpoint for `digiDART`.
pub const EP_IN: u8 = 0x82;
/// USB bulk OUT endpoint for `digiDART`.
pub const EP_OUT: u8 = 0x02;
/// Maximum amplifier fine-gain multiplier supported by `digiDART`.
pub const FINE_GAIN_MAX: f64 = 1.0;
/// Minimum amplifier fine-gain multiplier supported by `digiDART`.
pub const FINE_GAIN_MIN: f64 = 0.45;
const FINE_GAIN_RAW_MAX: u32 = 196_607;
const FINE_GAIN_RAW_MIN: u32 = 88_474;

const FINE_GAIN_STEP: f64 = 1.0 / 196_608.0;
/// Maximum number of spectrum channels accepted by [`read_spectrum`].
pub const MAX_CHANNELS: usize = 32_768;
/// Maximum valid hardware conversion gain (channels).
pub const MAX_CONV_GAIN: u32 = 16_384;
/// Minimum valid hardware conversion gain (channels).
pub const MIN_CONV_GAIN: u32 = 256;
/// USB Product ID for ORTEC `digiDART`.
pub const PRODUCT_ID: u16 = 0x0005;
/// Maximum number of spectrum channels transferred per `Spectrum` USB request (`8192`).
pub const SPECTRUM_CHUNK_SIZE: usize = 0x2000;
/// USB Vendor ID for ORTEC/AMETEK instruments.
pub const VENDOR_ID: u16 = 0x0A2D;

/// Binary command opcodes for the ORTEC `digiDART` USB protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Opcode {
    /// Clears spectrum channels and live/true time counters (`CLEAR`).
    Clear = 0x0002,
    /// Clears live/true time counters only (`CLEAR_COUNTERS`).
    ClearCounters = 0x0004,
    /// Clears spectrum channel data only (`CLEAR_DATA`).
    ClearData = 0x0005,
    /// Disables the high-voltage supply (`DISABLE_HV`).
    DisableHv = 0x000C,
    /// Enables the high-voltage supply (`ENABLE_HV`).
    EnableHv = 0x0015,
    /// Sets amplifier coarse gain (`SET_GAIN_COARSE`).
    SetGainCoarse = 0x0034,
    /// Sets MCA conversion gain / channel count (`SET_GAIN_CONVERSION`).
    SetGainConversion = 0x0035,
    /// Sets amplifier fine gain (`SET_GAIN_FINE`).
    SetGainFine = 0x0036,
    /// Sets target high-voltage bias (`SET_HV`).
    SetHv = 0x003B,
    /// Sets lower-level discriminator threshold (`SET_LLD`).
    SetLld = 0x0040,
    /// Sets upper-level discriminator threshold (`SET_ULD`).
    SetUld = 0x0058,
    /// Queries whether acquisition is active (`SHOW_ACTIVE`).
    ShowActive = 0x005D,
    /// Queries amplifier coarse gain (`SHOW_GAIN_COARSE`).
    ShowGainCoarse = 0x006F,
    /// Queries MCA conversion gain / channel count (`SHOW_GAIN_CONVERSION`).
    ShowGainConversion = 0x0070,
    /// Queries amplifier fine gain (`SHOW_GAIN_FINE`).
    ShowGainFine = 0x0071,
    /// Queries actual measured HV bias and flags (`SHOW_HV_ACTUAL`).
    ShowHvActual = 0x0077,
    /// Queries target HV bias and flags (`SHOW_HV_TARGET`).
    ShowHvTarget = 0x0078,
    /// Queries live time in 20 ms ticks (`SHOW_LIVE`).
    ShowLive = 0x007D,
    /// Queries lower-level discriminator (`SHOW_LLD`).
    ShowLld = 0x0081,
    /// Queries true (real) time in 20 ms ticks (`SHOW_TRUE`).
    ShowTrue = 0x009A,
    /// Starts spectrum acquisition (`START`).
    Start = 0x00A5,
    /// Stops spectrum acquisition (`STOP`).
    Stop = 0x00A9,
    /// Reads a slice of spectrum channels (`SPECTRUM`).
    Spectrum = 0x00BB,
}

fn check_status(name: &str, macro_err: u8, micro_err: u8) -> Result<(), DeviceError> {
    if macro_err != 0 || micro_err != 0 {
        return Err(DeviceError::Hardware(format!(
            "digiDART {name} error macro=0x{macro_err:02x} micro=0x{micro_err:02x}"
        )));
    }
    Ok(())
}

/// Executes a `digiDART` command and returns its 2-byte `(macro_err, micro_err)` status reply.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on USB transfer failure or [`DeviceError::Protocol`]
/// if the reply is empty or truncated.
pub async fn cmd(
    link: &dyn DeviceLink,
    opcode: Opcode,
    params: &[u32],
    timeout: Duration,
) -> Result<(u8, u8), DeviceError> {
    let pkt = encode_command(opcode as u16, 2, params);
    let r = send_recv(link, &pkt, 2, timeout).await?;
    Ok((r[0], r[1]))
}

/// Executes a `digiDART` command and fails if either `macro_err` or `micro_err` is non-zero.
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] on non-zero device status, or propagates any
/// transport/protocol error from [`cmd`].
pub async fn cmd_checked(
    link: &dyn DeviceLink,
    name: &str,
    opcode: Opcode,
    params: &[u32],
    timeout: Duration,
) -> Result<(), DeviceError> {
    let (e3, e4) = cmd(link, opcode, params, timeout).await?;
    check_status(name, e3, e4)
}

/// Converts a raw hardware fine-gain register value into its floating-point multiplier.
#[must_use]
pub fn decode_fine_gain(raw: u32) -> f64 {
    f64::from(raw) * FINE_GAIN_STEP
}

/// Encodes a command frame (`[opcode: u16 LE][reply_len: u16 LE][params: u32 BE...]`).
#[must_use]
pub fn encode_command(opcode: u16, reply_len: u16, params: &[u32]) -> Vec<u8> {
    // NOTE: Wire format mixes endianness: the 4-byte USB header is little-endian while
    // parameter words are big-endian.
    let mut buf = Vec::with_capacity(4 + params.len() * 4);
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&reply_len.to_le_bytes());
    for &p in params {
        buf.extend_from_slice(&p.to_be_bytes());
    }
    buf
}

/// Converts a fine-gain multiplier in `[0.45, 1.0]` to its raw hardware `u32` register value.
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `val` is non-finite or outside `[FINE_GAIN_MIN, FINE_GAIN_MAX]`.
pub fn encode_fine_gain(val: f64) -> Result<u32, DeviceError> {
    if !val.is_finite() || !(FINE_GAIN_MIN..=FINE_GAIN_MAX).contains(&val) {
        return Err(DeviceError::Protocol(format!(
            "digiDART fine gain {val} out of range [{FINE_GAIN_MIN}, {FINE_GAIN_MAX}]"
        )));
    }
    let raw = (val / FINE_GAIN_STEP + 0.5) as u32;
    Ok(raw.clamp(FINE_GAIN_RAW_MIN, FINE_GAIN_RAW_MAX))
}

/// Returns `true` if `val` is a supported discrete amplifier coarse-gain multiplier.
#[must_use]
pub fn is_valid_coarse_gain(val: u32) -> bool {
    COARSE_GAIN_OPTIONS.contains(&val)
}

/// Returns `true` if `val` is a valid hardware conversion-gain channel count (power of two in `256..=16384`).
#[must_use]
pub const fn is_valid_conv_gain(val: u32) -> bool {
    val >= MIN_CONV_GAIN && val <= MAX_CONV_GAIN && val.is_power_of_two()
}

/// Queries a single big-endian `u32` value (6-byte status + payload reply).
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] on non-zero status, or propagates any USB/protocol error.
///
/// # Panics
///
/// Cannot panic in practice because [`send_recv`] guarantees at least 6 bytes on `Ok`.
pub async fn query_u32_1(
    link: &dyn DeviceLink,
    name: &str,
    opcode: Opcode,
    timeout: Duration,
) -> Result<u32, DeviceError> {
    let pkt = encode_command(opcode as u16, 6, &[]);
    let r = send_recv(link, &pkt, 6, timeout).await?;
    check_status(name, r[0], r[1])?;
    Ok(u32::from_be_bytes(r[2..6].try_into().unwrap()))
}

/// Queries two big-endian `u32` values (10-byte status + payload reply).
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] on non-zero status, or propagates any USB/protocol error.
///
/// # Panics
///
/// Cannot panic in practice because [`send_recv`] guarantees at least 10 bytes on `Ok`.
pub async fn query_u32_2(
    link: &dyn DeviceLink,
    name: &str,
    opcode: Opcode,
    timeout: Duration,
) -> Result<(u32, u32), DeviceError> {
    let pkt = encode_command(opcode as u16, 10, &[]);
    let r = send_recv(link, &pkt, 10, timeout).await?;
    check_status(name, r[0], r[1])?;
    let a = u32::from_be_bytes(r[2..6].try_into().unwrap());
    let b = u32::from_be_bytes(r[6..10].try_into().unwrap());
    Ok((a, b))
}

/// Reads `count` spectrum channels starting at `start`, chunked by [`SPECTRUM_CHUNK_SIZE`].
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `count > MAX_CHANNELS` or a reply is truncated,
/// [`DeviceError::Hardware`] on non-zero chunk status, or [`DeviceError::Link`] on USB error.
///
/// # Panics
///
/// Cannot panic in practice because [`send_recv`] guarantees `reply_len >= 4` bytes on `Ok`.
pub async fn read_spectrum(
    link: &dyn DeviceLink,
    start: usize,
    count: usize,
    timeout: Duration,
) -> Result<Vec<f64>, DeviceError> {
    if count > MAX_CHANNELS {
        return Err(DeviceError::Protocol(format!(
            "digiDART spectrum channel count {count} exceeds maximum {MAX_CHANNELS}"
        )));
    }
    let mut out = Vec::with_capacity(count);
    let mut chan = start;
    let mut remaining = count;

    while remaining > 0 {
        let n = remaining.min(SPECTRUM_CHUNK_SIZE);
        let reply_len = n * 4 + 4;
        let pkt = encode_command(
            Opcode::Spectrum as u16,
            reply_len as u16,
            &[chan as u32, n as u32],
        );
        let r = send_recv(link, &pkt, reply_len, timeout).await?;

        // NOTE: Spectrum reply header is a 4-byte big-endian status word, whereas the
        // channel count words that follow are little-endian `u32`s.
        let status = u32::from_be_bytes(r[0..4].try_into().unwrap());
        if status != 0 {
            return Err(DeviceError::Hardware(format!(
                "digiDART SPECTRUM status=0x{status:08x} on chunk at {chan}"
            )));
        }

        for &chunk in r[4..4 + n * 4].as_chunks::<4>().0 {
            out.push(f64::from(u32::from_le_bytes(chunk)));
        }

        chan += n;
        remaining -= n;
    }

    Ok(out)
}

/// Sends `cmd` and reads exactly `reply_len` bytes across one or more [`DeviceLink::recv`] chunks.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on send/recv failure or timeout, or [`DeviceError::Protocol`]
/// if an empty USB reply is received before `reply_len` bytes accumulate.
pub async fn send_recv(
    link: &dyn DeviceLink,
    cmd: &[u8],
    reply_len: usize,
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    link.send(cmd).await?;

    let mut buf = Vec::with_capacity(reply_len);
    let start = Instant::now();

    while buf.len() < reply_len {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(DeviceError::Link(LinkError::Timeout(timeout)));
        }
        let chunk = link.recv(remaining).await?;
        if chunk.is_empty() {
            return Err(DeviceError::Protocol(format!(
                "digiDART short/empty USB reply: expected {reply_len} bytes, got {}",
                buf.len()
            )));
        }
        buf.extend_from_slice(&chunk);
    }

    if buf.len() > reply_len {
        return Err(DeviceError::Protocol(format!(
            "digiDART oversized USB reply: expected {reply_len} bytes, got {}",
            buf.len()
        )));
    }

    Ok(buf)
}
