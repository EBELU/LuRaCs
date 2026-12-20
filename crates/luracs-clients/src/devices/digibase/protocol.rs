//! Low-level ORTEC/AMETEK `digiBase` USB protocol framing and 640-bit status register.

use std::time::{Duration, Instant};

use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError};

/// Short timeout used when reading optional USB acknowledgment bytes.
pub const ACK_TIMEOUT: Duration = Duration::from_millis(50);
/// Inclusive upper bound on fine gain supported by `digiBase` hardware (`[0.25, 2.0]`).
pub const FINE_GAIN_MAX: f64 = 2.0;
/// Minimum fine gain supported by `digiBase` hardware.
pub const FINE_GAIN_MIN: f64 = 0.25;
/// Maximum HV setpoint supported by the 1.25 V DAC steps (`959 * 1.25 V = 1198.75 V`).
pub const MAX_HV_VOLTS: f64 = 1198.75;
/// Number of MCA channels in a `digiBase` spectrum.
pub const NUM_CHANNELS: usize = 1024;
/// USB Product ID for `digiBase-RH`.
pub const PRODUCT_ID_RH: u16 = 0x001F;
/// USB Product ID for standard `digiBase`.
pub const PRODUCT_ID_STD: u16 = 0x0013;
/// USB bulk IN endpoint for `digiBase-RH`.
pub const RH_IN_ENDPOINT: u8 = 0x82;
/// USB bulk OUT endpoint for `digiBase-RH`.
pub const RH_OUT_ENDPOINT: u8 = 0x08;
/// Byte length of a raw 1024-channel `u32` little-endian spectrum (`4096` bytes).
pub const SPECTRUM_BYTES: usize = NUM_CHANNELS * 4;
/// Byte length of the 640-bit hardware status/control register (`80` bytes).
pub const STATUS_REG_BYTES: usize = 80;
/// USB bulk IN endpoint for standard `digiBase`.
pub const STD_IN_ENDPOINT: u8 = 0x82;
/// USB bulk OUT endpoint for standard `digiBase`.
pub const STD_OUT_ENDPOINT: u8 = 0x02;
/// USB Vendor ID for ORTEC/AMETEK instruments.
pub const VENDOR_ID: u16 = 0x0A2D;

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

impl ExtGateMode {
    /// All canonical setting labels in UI display order.
    pub const ALL_LABELS: [&'static str; 3] = ["Off", "Coincidence", "Enabled"];

    /// Returns the canonical UI setting label matching `settings_schema`.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Coincidence => "Coincidence",
            Self::Enabled => "Enabled",
        }
    }

    /// Parses a UI setting string into an [`ExtGateMode`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `s` is not a recognized gate mode label.
    pub fn from_setting_str(s: &str) -> Result<Self, DeviceError> {
        match s {
            "Off" => Ok(Self::Off),
            "Coincidence" => Ok(Self::Coincidence),
            "Enabled" => Ok(Self::Enabled),
            other => Err(DeviceError::Protocol(format!(
                "invalid digiBase external gate mode {other:?} (expected Off, Coincidence, or Enabled)"
            ))),
        }
    }
}

/// 640-bit (80-byte, little-endian) `digiBase` hardware control and status register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRegister {
    bytes: [u8; STATUS_REG_BYTES],
}

/// Clears the 1024-channel spectrum (`0x02` followed by 4096 zero bytes).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] if sending the clear frame fails or a non-timeout
/// transport error occurs while draining the optional acknowledgment.
pub async fn clear_spectrum(link: &dyn DeviceLink, timeout: Duration) -> Result<(), DeviceError> {
    let mut pkt = vec![0u8; 1 + SPECTRUM_BYTES];
    pkt[0] = 0x02;
    link.send(&pkt).await?;
    match link.recv(timeout.min(ACK_TIMEOUT)).await {
        Ok(_) | Err(LinkError::Timeout(_)) => Ok(()),
        Err(e) => Err(DeviceError::Link(e)),
    }
}

/// Reads the 1024-channel spectrum (`0x80`), returning per-channel counts as `Vec<f64>`.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on USB transfer failure or [`DeviceError::Protocol`] if
/// fewer than [`SPECTRUM_BYTES`] bytes are received.
pub async fn read_spectrum_counts(
    link: &dyn DeviceLink,
    timeout: Duration,
) -> Result<Vec<f64>, DeviceError> {
    let data = send_and_read(link, &[0x80], SPECTRUM_BYTES, timeout).await?;
    if data.len() != SPECTRUM_BYTES {
        return Err(DeviceError::Protocol(format!(
            "digiBase spectrum size mismatch: expected {SPECTRUM_BYTES} bytes, got {}",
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

/// Reads the 80-byte hardware status register (`0x01`).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] on USB transfer failure or [`DeviceError::Protocol`] if
/// the response is shorter than [`STATUS_REG_BYTES`].
pub async fn read_status_register(
    link: &dyn DeviceLink,
    timeout: Duration,
) -> Result<StatusRegister, DeviceError> {
    let data = send_and_read(link, &[0x01], STATUS_REG_BYTES, timeout).await?;
    StatusRegister::from_slice(&data)
}

/// Sends `cmd` and reads at least `expected_len` bytes across one or more [`DeviceLink::recv`] calls.
///
/// # Errors
///
/// Returns [`DeviceError::Link`] if sending fails, reading fails, or `timeout` elapses
/// before `expected_len` bytes arrive.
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

/// Writes the 80-byte hardware status register (`0x00` + 80 bytes).
///
/// # Errors
///
/// Returns [`DeviceError::Link`] if sending fails or a non-timeout error occurs while
/// draining the optional USB acknowledgment.
pub async fn write_status_register(
    link: &dyn DeviceLink,
    reg: &StatusRegister,
    timeout: Duration,
) -> Result<(), DeviceError> {
    let mut pkt = Vec::with_capacity(1 + STATUS_REG_BYTES);
    pkt.push(0x00);
    pkt.extend_from_slice(reg.as_bytes());
    link.send(&pkt).await?;
    // NOTE: Some firmware revisions emit an ACK byte while others do not; treat timeout as benign.
    match link.recv(timeout.min(ACK_TIMEOUT)).await {
        Ok(_) | Err(LinkError::Timeout(_)) => Ok(()),
        Err(e) => Err(DeviceError::Link(e)),
    }
}

impl StatusRegister {
    /// Returns `true` if spectrum acquisition is currently enabled (bit `1`).
    #[must_use]
    pub const fn acq_running(&self) -> bool {
        self.get_bit(1)
    }

    /// Returns the raw 80-byte little-endian register image.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; STATUS_REG_BYTES] {
        &self.bytes
    }

    /// Returns the external gate mode decoded from bits `56..64`.
    #[must_use]
    pub fn ext_gate_mode(&self) -> ExtGateMode {
        match self.get_bits(56, 64) {
            1 => ExtGateMode::Coincidence,
            3 => ExtGateMode::Enabled,
            _ => ExtGateMode::Off,
        }
    }

    /// Returns the current amplifier fine-gain multiplier decoded from bits `96..128`.
    #[must_use]
    pub fn fine_gain(&self) -> f64 {
        f64::from(self.get_bits(96, 128)) / f64::from(0x0040_0000u32)
    }

    /// Constructs a [`StatusRegister`] from an exact 80-byte little-endian slice.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `data.len() != STATUS_REG_BYTES`.
    pub fn from_slice(data: &[u8]) -> Result<Self, DeviceError> {
        if data.len() != STATUS_REG_BYTES {
            return Err(DeviceError::Protocol(format!(
                "digiBase status register size mismatch: expected {STATUS_REG_BYTES} bytes, got {}",
                data.len()
            )));
        }
        let mut bytes = [0u8; STATUS_REG_BYTES];
        bytes.copy_from_slice(data);
        Ok(Self { bytes })
    }

    /// Reads a single bit at `idx` (`0..640`), returning `false` if out of range.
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

    /// Reads an unsigned integer from bit range `start..stop` (up to 32 bits).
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

    /// Returns `true` if high-voltage power is enabled (bit `6`).
    #[must_use]
    pub const fn hv_enabled(&self) -> bool {
        self.get_bit(6)
    }

    /// Returns the measured HV ADC readback in volts (`V`); call after toggling bit `610`.
    #[must_use]
    pub fn hv_readback(&self) -> f64 {
        let low = self.get_bits(24, 32);
        let high = self.get_bits(13, 15);
        f64::from(low | (high << 8)) * 1.25
    }

    /// Returns the target HV setpoint in volts (`V`, 1.25 V steps).
    #[must_use]
    pub fn hv_target(&self) -> f64 {
        f64::from(self.get_bits(336, 352)) * 1.25
    }

    /// Returns accumulated acquisition live time in seconds (`20 ms` / `50 Hz` ticks).
    #[must_use]
    pub fn livetime_secs(&self) -> f64 {
        f64::from(self.get_bits(224, 256)) / 50.0
    }

    /// Returns the lower-level discriminator threshold in channels (bits `170..180`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// These bit offsets were inherited verbatim from upstream `physkael/digiBase`;
    /// do NOT alter them without verifying against physical `digiBase` hardware.
    #[must_use]
    pub fn lld(&self) -> u32 {
        self.get_bits(170, 180)
    }

    /// Returns accumulated acquisition real time in seconds (`20 ms` / `50 Hz` ticks).
    #[must_use]
    pub fn realtime_secs(&self) -> f64 {
        f64::from(self.get_bits(288, 320)) / 50.0
    }

    /// Sets or clears the acquisition-running bit (bit `1`).
    pub const fn set_acq_running(&mut self, running: bool) {
        self.set_bit(1, running);
    }

    /// Sets or clears a single bit at `idx` (`0..640`).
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

    /// Writes an unsigned integer into bit range `start..stop` (up to 32 bits).
    pub fn set_bits(&mut self, start: usize, stop: usize, val: u32) {
        debug_assert!(start < stop && stop <= 640 && (stop - start) <= 32);
        if start >= stop || stop > STATUS_REG_BYTES * 8 || (stop - start) > 32 {
            return;
        }
        for (offset, idx) in (start..stop).enumerate() {
            self.set_bit(idx, ((val >> offset) & 1) != 0);
        }
    }

    /// Sets the external gate mode in bits `56..64`.
    pub fn set_ext_gate_mode(&mut self, mode: ExtGateMode) {
        self.set_bits(56, 64, mode as u32);
    }

    /// Encodes the amplifier fine-gain multiplier into bits `128..152`.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `val` is non-finite or outside `[FINE_GAIN_MIN, FINE_GAIN_MAX]`.
    pub fn set_fine_gain(&mut self, val: f64) -> Result<(), DeviceError> {
        if !val.is_finite() || !(FINE_GAIN_MIN..=FINE_GAIN_MAX).contains(&val) {
            return Err(DeviceError::Protocol(format!(
                "digiBase fine gain {val} out of range [{FINE_GAIN_MIN}, {FINE_GAIN_MAX}]"
            )));
        }
        let raw = ((val * f64::from(0x0040_0000u32)).round() as u32).min(0x007F_FFFF);
        // NOTE: Bit 23 (`0x0080_0000`, register bit 151) latches the new gain word on the digiBase FPGA.
        self.set_bits(128, 152, raw | 0x0080_0000);
        Ok(())
    }

    /// Enables or disables the high-voltage supply bit (bit `6`).
    pub const fn set_hv_enabled(&mut self, enabled: bool) {
        self.set_bit(6, enabled);
    }

    /// Sets the target HV setpoint in volts (`0.0..=MAX_HV_VOLTS`, quantized to `1.25 V` steps).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `volts` is non-finite or outside `[0.0, MAX_HV_VOLTS]`.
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

    /// Sets the lower-level discriminator threshold in channels (bits `170..180`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    pub fn set_lld(&mut self, val: u32) {
        self.set_bits(170, 180, val & 0x3FF);
    }

    /// Sets the upper-level discriminator threshold in channels (bits `176..192`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    pub fn set_uld(&mut self, val: u32) {
        self.set_bits(176, 192, val & 0xFFFF);
    }

    /// Returns the upper-level discriminator threshold in channels (bits `176..192`).
    ///
    /// # Warning
    /// Bits `170..180` (`lld`) and `176..192` (`uld`) overlap on bits `176..180`.
    /// Inherited verbatim from upstream `physkael/digiBase`; do NOT alter without
    /// physical hardware verification.
    #[must_use]
    pub fn uld(&self) -> u32 {
        self.get_bits(176, 192)
    }
}

impl Default for StatusRegister {
    fn default() -> Self {
        Self {
            bytes: [0u8; STATUS_REG_BYTES],
        }
    }
}
