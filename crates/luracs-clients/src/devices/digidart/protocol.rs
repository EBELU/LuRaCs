//! Low-level ORTEC `digiDART` USB protocol framing and command helpers.

use std::time::{Duration, Instant};

use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// USB Vendor ID for ORTEC instruments.
pub const VENDOR_ID: u16 = 0x0A2D;
/// USB Product ID for ORTEC `digiDART`.
pub const PRODUCT_ID: u16 = 0x0005;
/// USB bulk OUT endpoint address.
pub const EP_OUT: u8 = 0x02;
/// USB bulk IN endpoint address.
pub const EP_IN: u8 = 0x82;

/// Maximum number of spectrum channels read per USB transfer (`8192`).
pub const SPECTRUM_CHUNK_SIZE: usize = 0x2000;
/// Default conversion gain (channel count) assumed before querying hardware.
pub const DEFAULT_CHANNELS: usize = 8192;
/// Minimum valid conversion gain (channels).
pub const MIN_CONV_GAIN: u32 = 256;
/// Maximum valid conversion gain (channels).
pub const MAX_CONV_GAIN: u32 = 16_384;
/// Upper channel-count safety cap accepted by [`read_spectrum`].
pub const MAX_CHANNELS: usize = 32_768;

// NOTE: digiDART fine-gain DAC uses 3 * 2^16 = 196,608 steps per unit gain.
const FINE_GAIN_STEP: f64 = 1.0 / 196_608.0;
/// Minimum amplifier fine-gain multiplier supported by `digiDART`.
pub const FINE_GAIN_MIN: f64 = 0.45;
/// Maximum amplifier fine-gain multiplier supported by `digiDART`.
pub const FINE_GAIN_MAX: f64 = 1.0;
const FINE_GAIN_RAW_MIN: u32 = 88_474;
const FINE_GAIN_RAW_MAX: u32 = 196_607;

/// Checks whether a hardware conversion-gain channel count is a valid power of
/// two in `256..=16384`.
#[must_use]
pub const fn is_valid_conv_gain(val: u32) -> bool {
    val >= MIN_CONV_GAIN && val <= MAX_CONV_GAIN && val.is_power_of_two()
}

/// `digiDART` USB command opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Opcode {
    /// Clears spectrum channels and live/true time counters.
    Clear = 0x0002,
    /// Clears live/true time counters only.
    ClearCounters = 0x0004,
    /// Clears spectrum channel counts only.
    ClearData = 0x0005,
    /// Disables the high-voltage bias supply.
    DisableHv = 0x000C,
    /// Enables the high-voltage bias supply.
    EnableHv = 0x0015,
    /// Sets the coarse amplifier gain.
    SetGainCoarse = 0x0034,
    /// Sets the ADC conversion gain (channel count).
    SetGainConversion = 0x0035,
    /// Sets the fine amplifier gain raw DAC value.
    SetGainFine = 0x0036,
    /// Sets the target high-voltage bias in volts.
    SetHv = 0x003B,
    /// Sets the lower-level discriminator threshold in channels.
    SetLld = 0x0040,
    /// Sets the upper-level discriminator threshold in channels.
    SetUld = 0x0058,
    /// Queries whether acquisition is currently active.
    ShowActive = 0x005D,
    /// Queries the current coarse amplifier gain.
    ShowGainCoarse = 0x006F,
    /// Queries the current ADC conversion gain (channel count).
    ShowGainConversion = 0x0070,
    /// Queries the current fine amplifier gain raw DAC value.
    ShowGainFine = 0x0071,
    /// Queries the measured high-voltage bias and status flags.
    ShowHvActual = 0x0077,
    /// Queries the target high-voltage setpoint and status flags.
    ShowHvTarget = 0x0078,
    /// Queries the acquisition live-time counter (`20 ms` ticks).
    ShowLive = 0x007D,
    /// Queries the lower-level discriminator threshold.
    ShowLld = 0x0081,
    /// Queries the acquisition true/real-time counter (`20 ms` ticks).
    ShowTrue = 0x009A,
    /// Starts spectrum acquisition.
    Start = 0x00A5,
    /// Stops spectrum acquisition.
    Stop = 0x00A9,
    /// Reads a contiguous slice of spectrum channels.
    Spectrum = 0x00BB,
}

/// Encodes a standard `digiDART` command packet
/// (`[n_cmd: u16 LE][reply_len: u16 LE][params: u32 BE...]`).
#[must_use]
pub fn encode_command(opcode: u16, reply_len: u16, params: &[u32]) -> Vec<u8> {
    // NOTE: Command header (opcode, reply_len) is little-endian while 32-bit parameters are big-endian.
    let mut buf = Vec::with_capacity(4 + params.len() * 4);
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&reply_len.to_le_bytes());
    for &p in params {
        buf.extend_from_slice(&p.to_be_bytes());
    }
    buf
}

/// Sends a command and reads `reply_len` bytes across one or more
/// [`DeviceLink::recv`] chunks.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on send/receive failure or timeout, or
/// [`DeviceError::Protocol`] if the device returns an empty USB chunk before
/// `reply_len` bytes are received.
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
        tracing::warn!(
            expected = reply_len,
            actual = buf.len(),
            "digiDART USB reply contained unexpected trailing bytes"
        );
        buf.truncate(reply_len);
    }

    Ok(buf)
}

fn check_status(name: &str, macro_err: u8, micro_err: u8) -> Result<(), DeviceError> {
    if macro_err != 0 || micro_err != 0 {
        return Err(DeviceError::Hardware(format!(
            "digiDART {name} error macro=0x{macro_err:02x} micro=0x{micro_err:02x}"
        )));
    }
    Ok(())
}

/// Executes a command and returns its 2-byte `(macro_err, micro_err)` status.
///
/// # Errors
///
/// Returns [`DeviceError`] on USB transport failure, timeout, or short reply.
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

/// Executes a command and fails if `macro_err != 0 || micro_err != 0`.
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] if either status byte is non-zero, or
/// propagates transport/protocol errors from [`cmd`].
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

/// Queries a single big-endian `u32` value (6-byte reply).
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] on non-zero status bytes, or propagates
/// transport/protocol errors from [`send_recv`].
///
/// # Panics
///
/// Does not panic in practice; `send_recv` guarantees a 6-byte buffer.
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

/// Queries two big-endian `u32` values (10-byte reply).
///
/// # Errors
///
/// Returns [`DeviceError::Hardware`] on non-zero status bytes, or propagates
/// transport/protocol errors from [`send_recv`].
///
/// # Panics
///
/// Does not panic in practice; `send_recv` guarantees a 10-byte buffer.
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

/// Converts a fine-gain multiplier in `[0.45, 1.0]` into its raw hardware `u32`.
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `val` is non-finite or outside
/// `[FINE_GAIN_MIN, FINE_GAIN_MAX]`.
pub fn encode_fine_gain(val: f64) -> Result<u32, DeviceError> {
    if !val.is_finite() || !(FINE_GAIN_MIN..=FINE_GAIN_MAX).contains(&val) {
        return Err(DeviceError::Protocol(format!(
            "digiDART fine gain {val} out of range [{FINE_GAIN_MIN}, {FINE_GAIN_MAX}]"
        )));
    }
    let raw = (val / FINE_GAIN_STEP + 0.5) as u32;
    Ok(raw.clamp(FINE_GAIN_RAW_MIN, FINE_GAIN_RAW_MAX))
}

/// Converts a raw hardware fine-gain `u32` into a floating-point multiplier.
#[must_use]
pub fn decode_fine_gain(raw: u32) -> f64 {
    f64::from(raw) * FINE_GAIN_STEP
}

/// Reads `count` spectrum channels starting at `start`, chunked by
/// [`SPECTRUM_CHUNK_SIZE`].
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `count > MAX_CHANNELS`,
/// [`DeviceError::Hardware`] if a chunk status word is non-zero, or propagates
/// transport errors from [`send_recv`].
///
/// # Panics
///
/// Does not panic in practice; `send_recv` guarantees `reply_len >= 4` bytes.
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

        // NOTE: Spectrum reply status word is big-endian, whereas channel count words are little-endian.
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
