//! Low-level ORTEC/AMETEK `digiBase` protocol framing and 640-bit status
//! register.

use std::time::{Duration, Instant};

use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// USB Vendor ID for ORTEC/AMETEK instruments.
pub const VENDOR_ID: u16 = 0x0A2D;
/// USB Product ID for standard `digiBase`.
pub const PRODUCT_ID_STD: u16 = 0x0013;
/// USB Product ID for `digiBase-RH`.
pub const PRODUCT_ID_RH: u16 = 0x001F;
/// USB bulk OUT endpoint for standard `digiBase` (non-RH).
pub const STD_OUT_ENDPOINT: u8 = 0x02;
/// USB bulk IN endpoint for standard `digiBase` (non-RH).
pub const STD_IN_ENDPOINT: u8 = 0x82;
/// USB bulk OUT endpoint for `digiBase-RH` in normal operation.
pub const RH_OUT_ENDPOINT: u8 = 0x08;
/// USB bulk IN endpoint for `digiBase-RH` in normal operation.
pub const RH_IN_ENDPOINT: u8 = 0x82;

/// Number of MCA spectrum channels reported by `digiBase`.
pub const NUM_CHANNELS: usize = 1024;
/// Byte length of the 640-bit hardware status/control register.
pub const STATUS_REG_BYTES: usize = 80;
/// Byte length of the 1024-channel `u32` spectrum payload.
pub const SPECTRUM_BYTES: usize = NUM_CHANNELS * 4;
/// Maximum HV setpoint supported by the 1.25 V DAC steps (`959 * 1.25 V = 1198.75 V`).
pub const MAX_HV_VOLTS: f64 = 1198.75;
/// Minimum fine gain supported by `digiBase` hardware.
pub const FINE_GAIN_MIN: f64 = 0.25;
/// Exclusive upper bound on fine gain supported by `digiBase` hardware.
pub const FINE_GAIN_MAX: f64 = 2.0;
/// Short timeout used when reading optional USB acknowledgment bytes.
pub const ACK_TIMEOUT: Duration = Duration::from_millis(50);

/// External gate mode stored in bits `56..64` of the status register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExtGateMode {
    /// External gating disabled.
    Off = 0,
    /// Coincidence gating mode.
    Coincidence = 1,
    /// External gate enabled.
    Enabled = 3,
}

/// 640-bit (80-byte, little-endian) `digiBase` hardware control and status
/// register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRegister {
    bytes: [u8; STATUS_REG_BYTES],
}

impl Default for StatusRegister {
    fn default() -> Self {
        Self {
            bytes: [0u8; STATUS_REG_BYTES],
        }
    }
}

impl StatusRegister {
    /// Constructs a [`StatusRegister`] from an 80-byte little-endian slice.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `data.len() < STATUS_REG_BYTES`.
    pub fn from_slice(data: &[u8]) -> Result<Self, DeviceError> {
        if data.len() < STATUS_REG_BYTES {
            return Err(DeviceError::Protocol(format!(
                "digiBase status register too short: expected {STATUS_REG_BYTES} bytes, got {}",
                data.len()
            )));
        }
        let mut bytes = [0u8; STATUS_REG_BYTES];
        bytes.copy_from_slice(&data[..STATUS_REG_BYTES]);
        Ok(Self { bytes })
    }

    /// Returns the raw 80-byte little-endian register image.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; STATUS_REG_BYTES] {
        &self.bytes
    }

    /// Reads a single bit at `idx` (`0..640`), returning `false` if out of bounds.
    #[must_use]
    pub const fn get_bit(&self, idx: usize) -> bool {
        debug_assert!(idx < 640);
        if idx >= STATUS_REG_BYTES * 8 {
            return false;
        }
        let byte_idx = idx / 8;
        let bit_idx = idx % 8;
        ((self.bytes[byte_idx] >> bit_idx) & 1) != 0
    }

    /// Sets a single bit at `idx` (`0..640`), ignoring out-of-bounds indices.
    pub const fn set_bit(&mut self, idx: usize, val: bool) {
        debug_assert!(idx < 640);
        if idx >= STATUS_REG_BYTES * 8 {
            return;
        }
        let byte_idx = idx / 8;
        let bit_idx = idx % 8;
        if val {
            self.bytes[byte_idx] |= 1 << bit_idx;
        } else {
            self.bytes[byte_idx] &= !(1 << bit_idx);
        }
    }

    /// Reads an unsigned integer from bit range `[start..stop)` (up to 32 bits).
    #[must_use]
    pub fn get_bits(&self, start: usize, stop: usize) -> u32 {
        debug_assert!(start < stop && stop <= 640 && (stop - start) <= 32);
        if start >= stop || stop > STATUS_REG_BYTES * 8 || (stop - start) > 32 {
            return 0;
        }
        let mut out = 0u32;
        for (offset, idx) in (start..stop).enumerate() {
            if self.get_bit(idx) {
                out |= 1u32 << offset;
            }
        }
        out
    }

    /// Writes an unsigned integer into bit range `[start..stop)` (up to 32 bits).
    pub fn set_bits(&mut self, start: usize, stop: usize, val: u32) {
        debug_assert!(start < stop && stop <= 640 && (stop - start) <= 32);
        if start >= stop || stop > STATUS_REG_BYTES * 8 || (stop - start) > 32 {
            return;
        }
        for (offset, idx) in (start..stop).enumerate() {
            self.set_bit(idx, ((val >> offset) & 1) != 0);
        }
    }

    /// Returns whether spectrum acquisition is currently enabled (bit `1`).
    #[must_use]
    pub const fn acq_running(&self) -> bool {
        self.get_bit(1)
    }

    /// Enables or disables spectrum acquisition (bit `1`).
    pub const fn set_acq_running(&mut self, running: bool) {
        self.set_bit(1, running);
    }

    /// Returns whether high-voltage bias output is enabled (bit `6`).
    #[must_use]
    pub const fn hv_enabled(&self) -> bool {
        self.get_bit(6)
    }

    /// Enables or disables high-voltage bias output (bit `6`).
    pub const fn set_hv_enabled(&mut self, enabled: bool) {
        self.set_bit(6, enabled);
    }

    /// Returns acquisition live time in seconds (`20 ms` / `50 Hz` ticks).
    #[must_use]
    pub fn livetime_secs(&self) -> f64 {
        f64::from(self.get_bits(224, 256)) / 50.0
    }

    /// Returns acquisition real time in seconds (`20 ms` / `50 Hz` ticks).
    #[must_use]
    pub fn realtime_secs(&self) -> f64 {
        f64::from(self.get_bits(288, 320)) / 50.0
    }

    /// Returns the HV target setpoint in volts (`1.25 V` increments).
    #[must_use]
    pub fn hv_target(&self) -> f64 {
        f64::from(self.get_bits(336, 352)) * 1.25
    }

    /// Sets the HV target setpoint in volts (`0.0..=1198.75`, rounded to
    /// `1.25 V` steps).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `volts` is non-finite or outside
    /// `[0.0, MAX_HV_VOLTS]`.
    pub fn set_hv_target(&mut self, volts: f64) -> Result<(), DeviceError> {
        if !volts.is_finite() || !(0.0..=MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiBase HV {volts} V out of range [0, {MAX_HV_VOLTS}]"
            )));
        }
        let raw = (volts / 1.25).round() as u32;
        self.set_bits(336, 352, raw);
        Ok(())
    }

    /// Returns the measured HV ADC readback in volts (after toggling bit `610`).
    #[must_use]
    pub fn hv_readback(&self) -> f64 {
        // NOTE: 10-bit HV ADC readback is split across bits 24..32 (low) and 13..15 (high) at 1.25 V/LSB.
        let low = self.get_bits(24, 32);
        let high = self.get_bits(13, 15);
        f64::from(low | (high << 8)) * 1.25
    }

    /// Returns the lower-level discriminator threshold (bits `170..180`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// These bit offsets were inherited verbatim from upstream `physkael/digiBase`;
    /// do NOT alter them without verifying against physical `digiBase` hardware.
    #[must_use]
    pub fn lld(&self) -> u32 {
        self.get_bits(170, 180)
    }

    /// Sets the lower-level discriminator threshold (bits `170..180`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    pub fn set_lld(&mut self, val: u32) {
        self.set_bits(170, 180, val & 0x3FF);
    }

    /// Returns the upper-level discriminator threshold (bits `176..192`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    #[must_use]
    pub fn uld(&self) -> u32 {
        self.get_bits(176, 192)
    }

    /// Sets the upper-level discriminator threshold (bits `176..192`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    pub fn set_uld(&mut self, val: u32) {
        self.set_bits(176, 192, val & 0xFFFF);
    }

    /// Returns the active amplifier fine-gain multiplier (bits `96..128`).
    #[must_use]
    pub fn fine_gain(&self) -> f64 {
        f64::from(self.get_bits(96, 128)) / f64::from(0x0040_0000u32)
    }

    /// Sets the target amplifier fine-gain multiplier in `[0.25, 2.0)`.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `val` is non-finite or outside
    /// `[FINE_GAIN_MIN, FINE_GAIN_MAX)`.
    pub fn set_fine_gain(&mut self, val: f64) -> Result<(), DeviceError> {
        if !val.is_finite() || !(FINE_GAIN_MIN..FINE_GAIN_MAX).contains(&val) {
            return Err(DeviceError::Protocol(format!(
                "digiBase fine gain {val} out of range [{FINE_GAIN_MIN}, {FINE_GAIN_MAX})"
            )));
        }
        // NOTE: Fine gain uses Q2.22 fixed-point (1.0 = 0x0040_0000); bit 23 (0x0080_0000) latches the target.
        let raw = (val * f64::from(0x0040_0000u32)) as u32;
        self.set_bits(128, 152, raw | 0x0080_0000);
        Ok(())
    }
}

/// Sends a command and reads at least `expected_len` bytes across one or more
/// [`DeviceLink::recv`] calls.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on send/receive failure or if `timeout`
/// elapses before `expected_len` bytes arrive.
pub async fn send_and_read(
    link: &dyn DeviceLink,
    cmd: &[u8],
    expected_len: usize,
    timeout: Duration,
) -> Result<Vec<u8>, DeviceError> {
    link.send(cmd).await?;
    let mut buf = Vec::with_capacity(expected_len);
    let start = Instant::now();

    while buf.len() < expected_len {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(DeviceError::Link(LinkError::Timeout(timeout)));
        }
        let chunk = link.recv(remaining).await?;
        if chunk.is_empty() {
            // NOTE: USB zero-length packets (ZLPs) can precede or interleave bulk payload chunks.
            tokio::task::yield_now().await;
            continue;
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(buf)
}

/// Reads the 80-byte status register (`0x01`).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on USB transfer failure or timeout, or
/// [`DeviceError::Protocol`] if the reply is shorter than 80 bytes.
pub async fn read_status_register(
    link: &dyn DeviceLink,
    timeout: Duration,
) -> Result<StatusRegister, DeviceError> {
    let data = send_and_read(link, &[0x01], STATUS_REG_BYTES, timeout).await?;
    StatusRegister::from_slice(&data)
}

/// Writes the 80-byte status register (`0x00` followed by 80 bytes).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] if sending fails or reading the optional
/// acknowledgment fails with a non-timeout transport error.
pub async fn write_status_register(
    link: &dyn DeviceLink,
    reg: &StatusRegister,
    timeout: Duration,
) -> Result<(), DeviceError> {
    let mut pkt = Vec::with_capacity(1 + STATUS_REG_BYTES);
    pkt.push(0x00);
    pkt.extend_from_slice(reg.as_bytes());
    link.send(&pkt).await?;
    // NOTE: Drain optional ack byte(s); a timeout means no ack was sent, but propagate transport errors.
    match link.recv(timeout.min(ACK_TIMEOUT)).await {
        Ok(_) | Err(LinkError::Timeout(_)) => Ok(()),
        Err(e) => Err(DeviceError::Link(e)),
    }
}

/// Clears the 1024-channel spectrum (`0x02` followed by 4096 zero bytes).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] if sending fails or reading the optional
/// acknowledgment fails with a non-timeout transport error.
pub async fn clear_spectrum(link: &dyn DeviceLink, timeout: Duration) -> Result<(), DeviceError> {
    let mut pkt = vec![0u8; 1 + SPECTRUM_BYTES];
    pkt[0] = 0x02;
    link.send(&pkt).await?;
    match link.recv(timeout.min(ACK_TIMEOUT)).await {
        Ok(_) | Err(LinkError::Timeout(_)) => Ok(()),
        Err(e) => Err(DeviceError::Link(e)),
    }
}

/// Reads the 1024-channel spectrum (`0x80`), returning counts as `Vec<f64>`.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on USB transfer failure or timeout, or
/// [`DeviceError::Protocol`] if fewer than [`SPECTRUM_BYTES`] bytes arrive.
pub async fn read_spectrum_counts(
    link: &dyn DeviceLink,
    timeout: Duration,
) -> Result<Vec<f64>, DeviceError> {
    let data = send_and_read(link, &[0x80], SPECTRUM_BYTES, timeout).await?;
    if data.len() < SPECTRUM_BYTES {
        return Err(DeviceError::Protocol(format!(
            "digiBase spectrum too short: expected {SPECTRUM_BYTES} bytes, got {}",
            data.len()
        )));
    }
    let counts = data[..SPECTRUM_BYTES]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f64::from(u32::from_le_bytes(c)))
        .collect();
    Ok(counts)
}
