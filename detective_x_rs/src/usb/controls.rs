//! Domain-grouped borrowed control handles and async List Mode stream for [`DetectiveXUsb`].
//!
//! Each handle borrows `&DetectiveXUsb<T>` with zero allocation, implements `Copy + Clone + Debug`,
//! and serializes all USB exchanges through the parent client's async [`tokio::sync::Mutex`].
//!
//! All non-idempotent hardware mutations (HV enable/disable, starts, stops, clears, FIFO reads,
//! parameter writes) strictly enforce [`RetryPolicy::NonIdempotent`] regardless of the client's
//! configured idempotent retry policy.

use std::fmt;
use std::time::Duration;

use crate::error::{DetectiveXError, Result};
use crate::transport::UsbTransport;
use crate::types::{
    AcquisitionMode, AcquisitionStatus, CrystalTelemetry, DeviceInfo, GpsFix, HighVoltageStatus,
    InsightWaveform, ListBatch, Polarity, Presets, RetryPolicy, RoiMask, RoundedOutcome, Spectrum,
    StabilizerStatus, StabilizerWindow,
};
use crate::usb::DetectiveXUsb;
use crate::usb::data::{self, PhaView};
use crate::usb::protocol::{
    self, AudioVolume, CalibrationInterval, ClickerSensitivity, CoolerStatus, GateMode,
    HprdsStatus, MAX_HV_TARGET_VOLTS, Vmon3Status, opcodes,
};

macro_rules! define_usb_handle {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name<'client, T: UsbTransport = Box<dyn UsbTransport>> {
            client: &'client DetectiveXUsb<T>,
        }

        impl<T: UsbTransport> Copy for $name<'_, T> {}

        impl<T: UsbTransport> Clone for $name<'_, T> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<T: UsbTransport> fmt::Debug for $name<'_, T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("variant", &self.client.variant())
                    .field("serial", &self.client.serial_number())
                    .finish()
            }
        }

        impl<'client, T: UsbTransport> $name<'client, T> {
            pub(crate) const fn new(client: &'client DetectiveXUsb<T>) -> Self {
                Self { client }
            }
        }
    };
}

/// HV status bit 2 (`0x04`): `1` when HV output is enabled.
const HV_STATUS_ENABLED_BIT: u32 = 0x04;

/// Maximum isotope/report list count accepted from wire queries to prevent unbounded allocation.
const MAX_NUCLIDE_LIST_ITEMS: u32 = 256;

/// Total dual-view PHA channel memory (`32,768` = `0x8000`) as `u32`.
const MAX_TOTAL_PHA_CHANNELS_U32: u32 = 0x8000;

/// High-voltage external shutdown polarity/mode (`SET_SHUTDOWN_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum HvShutdownMode {
    /// ORTEC shutdown polarity (`0x004D`).
    Ortec,
    /// Smart shutdown mode (`0x00D6`, default reported by `SHOW_SHUTDOWN`).
    Smart,
    /// TTL shutdown polarity (`0x004E`).
    Ttl,
}

impl HvShutdownMode {
    /// Returns the single binary USB opcode selecting this shutdown mode.
    #[must_use]
    pub const fn to_opcode(self) -> u16 {
        match self {
            Self::Ortec => opcodes::SET_SHUTDOWN_ORTEC,
            Self::Ttl => opcodes::SET_SHUTDOWN_TTL,
            Self::Smart => opcodes::SET_SHUTDOWN_SMART,
        }
    }
}

/// Stabilizer peak-alignment mode (`SET_PEAK_ALIGNMENT` `0x0100` / `SHOW_PEAK_ALIGNMENT` `0x0101`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PeakAlignmentMode {
    /// Automatic peak alignment (`0`).
    Auto,
    /// Manual peak alignment (`1`).
    Manual,
}

impl PeakAlignmentMode {
    /// Converts a raw wire mode word (`0` = Auto, non-zero = Manual) into a [`PeakAlignmentMode`].
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        if raw == 0 { Self::Auto } else { Self::Manual }
    }

    /// Returns the wire mode word (`0` = Auto, `1` = Manual).
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Manual => 1,
        }
    }
}

/// Snapshot of on-board nuclide identification and automatic energy calibration status.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NuclideIdStatus {
    /// Whether automatic energy calibration is enabled (`SHOW_CALIBRATION_AUTOMATIC`, `0x015B`).
    pub auto_calibration_enabled: bool,
    /// Configured automatic energy calibration interval (`SHOW_CALIBRATION_INTERVAL`, `0x015C`).
    pub calibration_interval: CalibrationInterval,
    /// Number of currently identified isotopes (`SHOW_ISOTOPE_COUNT`, `0x01A1`).
    pub isotope_count: u32,
    /// Active nuclide identifier mode code (`SHOW_MODE_IDENTIFIER`, `0x01CA`).
    pub mode: u32,
    /// Number of available nuclide report lines (`SHOW_REPORT_LINES`, `0x016D`).
    pub report_lines: u32,
    /// Nuclide identifier firmware/algorithm version string (`SHOW_VERSION_IDENTIFIER`, `0x0145`).
    pub version: String,
}

/// `InSight` / Sample oscilloscope trigger source (`SET_TRIGGER_SAMPLE` `0x0055` / `SHOW_TRIGGER_SAMPLE` `0x00BA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SampleTriggerMode {
    /// External gate trigger (`3`, `"3GATE"`).
    Gate = 3,
    /// Lower-level discriminator trigger (`0`, `"0LLD"`).
    Lld = 0,
    /// Peak-detector trigger (`1`, `"1PKD"`).
    PeakDetect = 1,
    /// Random trigger (`2`, `"2RANDOM"`).
    Random = 2,
}

impl SampleTriggerMode {
    /// Decodes a raw wire code (`0..=3`) into a [`SampleTriggerMode`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `raw > 3`.
    pub fn from_wire(raw: u32) -> Result<Self> {
        match raw {
            0 => Ok(Self::Lld),
            1 => Ok(Self::PeakDetect),
            2 => Ok(Self::Random),
            3 => Ok(Self::Gate),
            _ => Err(DetectiveXError::Protocol(format!(
                "unrecognized SHOW_TRIGGER_SAMPLE code: {raw}"
            ))),
        }
    }

    /// Returns the raw wire code (`0..=3`).
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        self as u32
    }
}

/// Instrument real-time clock date and time components (`SHOW_DATE` `0x0068` / `SHOW_TIME` `0x0098`).
///
/// On the wire, `SET_DATE` (`0x002D`) and `SHOW_DATE` (`0x0068`) transmit `(day, month, year_2digit)`
/// where `year_2digit` is `0..=99` (`& 0xFF`). [`Self::year`] accepts either 2-digit (`0..=99`) or
/// 4-digit (`2000..=2099`) years on write and reconstructs 4-digit years (`2000 + y`) on read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InstrumentClock {
    /// Calendar day of month (`1..=31`).
    pub day: u32,
    /// Hour of day (`0..=23`).
    pub hour: u32,
    /// Minute (`0..=59`).
    pub minute: u32,
    /// Calendar month (`1..=12`).
    pub month: u32,
    /// Second (`0..=59`).
    pub second: u32,
    /// Calendar year (`0..=99` or `2000..=2099`; read back as 4-digit `2000..=2099`).
    pub year: u32,
}

impl InstrumentClock {
    /// Validates basic calendar and clock field ranges before writing to the instrument RTC.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if any field is outside valid calendar/clock bounds.
    pub fn validate(&self) -> Result<()> {
        let _ = self.year_2digit()?;
        if !(1..=12).contains(&self.month) {
            return Err(DetectiveXError::invalid_parameter(
                "month",
                format!("must be in 1..=12, got {}", self.month),
            ));
        }
        if !(1..=31).contains(&self.day) {
            return Err(DetectiveXError::invalid_parameter(
                "day",
                format!("must be in 1..=31, got {}", self.day),
            ));
        }
        if self.hour > 23 {
            return Err(DetectiveXError::invalid_parameter(
                "hour",
                format!("must be in 0..=23, got {}", self.hour),
            ));
        }
        if self.minute > 59 {
            return Err(DetectiveXError::invalid_parameter(
                "minute",
                format!("must be in 0..=59, got {}", self.minute),
            ));
        }
        if self.second > 59 {
            return Err(DetectiveXError::invalid_parameter(
                "second",
                format!("must be in 0..=59, got {}", self.second),
            ));
        }
        Ok(())
    }

    /// Normalizes [`Self::year`] into the wire 2-digit year (`0..=99`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `year` is outside `0..=99` and `2000..=2099`.
    pub fn year_2digit(&self) -> Result<u32> {
        if self.year <= 99 {
            Ok(self.year)
        } else if (2000..=2099).contains(&self.year) {
            Ok(self.year.saturating_sub(2000))
        } else {
            Err(DetectiveXError::invalid_parameter(
                "year",
                format!("must be in 0..=99 or 2000..=2099, got {}", self.year),
            ))
        }
    }
}

define_usb_handle!(
    /// High-voltage bias supply target, actual readback, polarity, shutdown, and health handle.
    HvControl
);

define_usb_handle!(
    /// Amplifier gain (conversion/coarse/fine/fast), LLD/ULD, pole-zero, BLR, LFR, and auxiliary threshold handle.
    AmpControl
);

define_usb_handle!(
    /// Trapezoidal pulse shaping (rise time, flat top, corrections, collection delay, and auto-optimize) handle.
    ShapingControl
);

define_usb_handle!(
    /// Hardware coincidence / anticoincidence / inhibit gate control handle.
    GateControl
);

define_usb_handle!(
    /// Acquisition presets (live time, real time, integral, peak, overflow, MDA, uncertainty) handle.
    PresetControl
);

define_usb_handle!(
    /// Hardware gain/zero spectrum stabilizer and peak alignment control handle.
    StabilizerControl
);

define_usb_handle!(
    /// Cryocooler, HPGe crystal temperature, `VMON3`, `HPRDS`, dose, neutron, battery, and GPS telemetry handle.
    CoolerControl
);

define_usb_handle!(
    /// On-board nuclide/isotope identification and automatic energy calibration control handle.
    NuclideControl
);

define_usb_handle!(
    /// Headphone volume, speaker volume, and audio clicker control handle.
    AudioControl
);

define_usb_handle!(
    /// Acquisition lifecycle, operating mode, PHA View 0/1 readout/writeback, and timer/integral handle.
    AcquisitionControl
);

define_usb_handle!(
    /// High-speed List Mode FIFO batch readout, async stream, and list-mode preset/counter handle.
    ListModeControl
);

define_usb_handle!(
    /// Sample / `InSight` digital oscilloscope trigger, threshold, and waveform capture handle.
    InsightControl
);

define_usb_handle!(
    /// Hardware bit-31 Region-of-Interest (ROI) control and full-mask readout handle.
    RoiControl
);

define_usb_handle!(
    /// System identity, feature mask, RTC clock, application data, stored spectra, and raw opcode handle.
    SystemControl
);

// ============================================================================
// 1. HvControl
// ============================================================================

impl<T: UsbTransport> HvControl<'_, T> {
    /// Queries the measured actual high-voltage bias in volts (`SHOW_HV_ACTUAL`, `0x0077`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn actual(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (volts, _) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_HV_ACTUAL, retry).await?;
        drop(inner);
        Ok(volts)
    }

    /// Clears latched HV health fault flags (`CLEAR_HV_HEALTH`, `0x00D3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_health(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::CLEAR_HV_HEALTH,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Disables the HPGe high-voltage bias supply (`DISABLE_HV`, `0x000C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn disable(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DISABLE_HV,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Enables the HPGe high-voltage bias supply (`ENABLE_HV`, `0x0015`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn enable(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::ENABLE_HV,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the HV health bitmask (`SHOW_HV_HEALTH`, `0x00D2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn health(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_HV_HEALTH, retry).await
    }

    /// Queries whether HV dim mode is enabled (`SHOW_HV_DIM`, `0x0115`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn is_dim(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_HV_DIM, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries whether the high-voltage output is currently enabled (`SHOW_HV`, `0x0076`, bit 2).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn is_enabled(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (_, status_bits) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_HV, retry).await?;
        drop(inner);
        Ok((status_bits & HV_STATUS_ENABLED_BIT) != 0)
    }

    /// Returns the maximum permitted HV target setpoint in volts (`5000` V, `MINMAX[18]`).
    #[must_use]
    pub const fn limit(&self) -> u32 {
        MAX_HV_TARGET_VOLTS
    }

    /// Queries whether HV overload / hardware shutdown is currently tripped (`SHOW_SHUTDOWN_ACTUAL`, `0x0091`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn overload(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let val =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_SHUTDOWN_ACTUAL, retry).await?;
        drop(inner);
        Ok(val != 0)
    }

    /// Queries the configured HV polarity (`SHOW_HV_POLARITY`, `0x00D1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn polarity(&self) -> Result<Polarity> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_HV_POLARITY, retry).await?;
        drop(inner);
        Ok(if raw == 0 {
            Polarity::Negative
        } else {
            Polarity::Positive
        })
    }

    /// Queries the recommended HV string stored in the detector (`SHOW_HV_RECOMMEND`, `0x00D7`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn recommended(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string(
            &mut inner.transport,
            opcodes::SHOW_HV_RECOMMEND,
            0x80,
            retry,
        )
        .await
    }

    /// Enables or disables HV dim mode (`ENABLE_HV_DIM` `0x0113` / `DISABLE_HV_DIM` `0x0114`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_dim(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_HV_DIM
        } else {
            opcodes::DISABLE_HV_DIM
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Enables or disables the high-voltage bias supply.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_enabled(&self, enabled: bool) -> Result<()> {
        if enabled {
            self.enable().await
        } else {
            self.disable().await
        }
    }

    /// Sets the HV polarity (`SET_HV_POLARITY`, `0x00F4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_polarity(&self, polarity: Polarity) -> Result<()> {
        let raw = match polarity {
            Polarity::Negative => 0,
            Polarity::Positive => 1,
        };
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_HV_POLARITY,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Configures the HV external shutdown polarity/mode (`0x004D` / `0x004E` / `0x00D6`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_shutdown_mode(&self, mode: HvShutdownMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            mode.to_opcode(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the HV thermal shutdown temperature threshold in °C (`SET_SHUTDOWN_TEMPERATURE`, `0x00F9`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `temp_c` is non-finite, or transport/device errors.
    pub async fn set_shutdown_temperature_c(&self, temp_c: f32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_f32(
            &mut inner.transport,
            opcodes::SET_SHUTDOWN_TEMPERATURE,
            temp_c,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the target high-voltage bias in volts (`0..=5000` V, `SET_HV`, `0x003B`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `volts > 5000`, or transport/protocol/device errors.
    pub async fn set_target(&self, volts: u32) -> Result<()> {
        let validated = protocol::validate_hv_target_volts(volts)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_HV,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Returns the reported HV shutdown mode (`HvShutdownMode::Smart`, matching `SHOW_SHUTDOWN` `"0SMA"`).
    #[must_use]
    pub const fn shutdown_mode(&self) -> HvShutdownMode {
        HvShutdownMode::Smart
    }

    /// Queries the HV thermal shutdown temperature threshold in °C (`SHOW_SHUTDOWN_TEMPERATURE`, `0x00FA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn shutdown_temperature_c(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(
            &mut inner.transport,
            opcodes::SHOW_SHUTDOWN_TEMPERATURE,
            retry,
        )
        .await
    }

    /// Queries a complete [`HighVoltageStatus`] snapshot (enable flag, target V, actual V, polarity).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<HighVoltageStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (target_v, _target_stat) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_HV_TARGET, retry).await?;
        let (actual_v, actual_stat) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_HV_ACTUAL, retry).await?;
        let pol_raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_HV_POLARITY, retry).await?;
        drop(inner);
        let polarity = if pol_raw == 0 {
            Polarity::Negative
        } else {
            Polarity::Positive
        };
        Ok(HighVoltageStatus {
            enabled: (actual_stat & HV_STATUS_ENABLED_BIT) != 0,
            target_volts: f64::from(target_v),
            actual_volts: f64::from(actual_v),
            polarity: Some(polarity),
        })
    }

    /// Queries the configured target high-voltage bias in volts (`SHOW_HV_TARGET`, `0x0078`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn target(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (volts, _) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_HV_TARGET, retry).await?;
        drop(inner);
        Ok(volts)
    }
}

// ============================================================================
// 2. AmpControl
// ============================================================================

impl<T: UsbTransport> AmpControl<'_, T> {
    /// Queries whether the automatic baseline restorer is enabled (`SHOW_BLRESTORE_AUTOMATIC`, `0x005F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn auto_bl_restore(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_BLRESTORE_AUTOMATIC,
            retry,
        )
        .await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries an auxiliary discriminator threshold (`channel` in `0..=1`, `SHOW_AUX_THRESHOLD`, `0x01B3`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `channel > 1`, or transport/protocol/device errors.
    pub async fn aux_threshold(&self, channel: u32) -> Result<f64> {
        if channel > 1 {
            return Err(DetectiveXError::invalid_parameter(
                "aux_channel",
                format!("must be in 0..=1, got {channel}"),
            ));
        }
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_AUX_THRESHOLD,
            channel,
            retry,
        )
        .await?;
        drop(inner);
        Ok(protocol::decode_aux_threshold(raw))
    }

    /// Queries the decoded baseline-restorer time constant (`SHOW_BLRESTORE`, `0x0060`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn bl_restore(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_BLRESTORE, retry).await?;
        drop(inner);
        protocol::decode_blrestore(raw)
    }

    /// Queries the coarse gain multiplier (`SHOW_GAIN_COARSE`, `0x006F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn coarse_gain(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_COARSE, retry).await
    }

    /// Queries the ADC conversion gain channel count (`SHOW_GAIN_CONVERSION`, `0x0070`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn conversion_gain(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let channels =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_CONVERSION, retry).await?;
        if channels > 0 {
            inner.conversion_gain = channels;
            inner.conversion_gain_known = true;
        }
        drop(inner);
        Ok(channels)
    }

    /// Queries the fast-channel gain (`SHOW_GAIN_FAST`, `0x01A5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn fast_gain(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_FAST, retry).await
    }

    /// Queries the active fine gain multiplier (`SHOW_GAIN_FINE`, `0x0071`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn fine_gain(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_FINE, retry).await?;
        drop(inner);
        Ok(protocol::decode_fine_gain(raw))
    }

    /// Queries the amplifier input signal polarity (`SHOW_GAIN_POLARITY`, `0x0072`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn input_polarity(&self) -> Result<Polarity> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_POLARITY, retry).await?;
        drop(inner);
        Ok(if raw == 0 {
            Polarity::Negative
        } else {
            Polarity::Positive
        })
    }

    /// Queries whether the low-frequency rejecter is enabled (`SHOW_LFR`, `0x012C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn lfr(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_LFR, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the lower-level discriminator channel (`SHOW_LLDISCRIMINATOR`, `0x0081`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn lld(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_LLDISCRIMINATOR, retry).await
    }

    /// Queries pole-zero status `(auto_enabled, pz_value)` (`SHOW_PZADJUST`, `0x0089`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn pole_zero(&self) -> Result<(bool, u32)> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (auto_raw, value) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_PZADJUST, retry).await?;
        drop(inner);
        Ok((auto_raw != 0, value))
    }

    /// Enables or disables the automatic baseline restorer (`0x0013` / `0x000A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_auto_bl_restore(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_BLRESTORE_AUTOMATIC
        } else {
            opcodes::DISABLE_BLRESTORE_AUTOMATIC
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Enables or disables automatic pole-zero (`0x0018` / `0x000E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_auto_pz(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_PZADJUST_AUTOMATIC
        } else {
            opcodes::DISABLE_PZADJUST_AUTOMATIC
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Sets an auxiliary discriminator threshold (`0.0..=4.98046875`, step `5/256`, `channel` in `0..=1`,
    /// `SET_AUX_THRESHOLD`, `0x01B2`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `volts` is non-finite/out of range or `channel > 1`,
    /// or transport/protocol/device errors.
    pub async fn set_aux_threshold(&self, volts: f64, channel: u32) -> Result<RoundedOutcome<f64>> {
        if channel > 1 {
            return Err(DetectiveXError::invalid_parameter(
                "aux_channel",
                format!("must be in 0..=1, got {channel}"),
            ));
        }
        let (raw, outcome) = protocol::encode_aux_threshold(volts)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::SET_AUX_THRESHOLD,
            raw,
            channel,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the manual baseline-restorer time constant (`10.0..=100.0`, `SET_BLRESTORE`, `0x0027`).
    ///
    /// Uses the exponential wire encoding `floor((1 - exp(-0.1 / tc)) * 2048 + 0.5)`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `time_constant` is outside `10.0..=100.0`, or
    /// transport/protocol/device errors.
    pub async fn set_bl_restore(&self, time_constant: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = protocol::encode_blrestore(time_constant)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_BLRESTORE,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the coarse gain multiplier (`1, 2, 4, 8, 16, 32`, `SET_GAIN_COARSE`, `0x0034`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `gain` is not one of `[1, 2, 4, 8, 16, 32]`, or
    /// transport/protocol/device errors.
    pub async fn set_coarse_gain(&self, gain: u32) -> Result<()> {
        let validated = protocol::validate_coarse_gain(gain)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_COARSE,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the ADC conversion gain channel count (`512..=16384`, `SET_GAIN_CONVERSION`, `0x0035`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `channels` is not a valid power-of-two gain in
    /// `512..=16384`, or transport/protocol/device errors.
    pub async fn set_conversion_gain(&self, channels: u32) -> Result<()> {
        let validated = protocol::validate_conversion_gain(channels)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_CONVERSION,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        inner.conversion_gain = validated;
        inner.conversion_gain_known = true;
        drop(inner);
        Ok(())
    }

    /// Sets the fast-channel gain (`0..=3`, `SET_GAIN_FAST`, `0x01A4`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `gain > 3`, or transport/protocol/device errors.
    pub async fn set_fast_gain(&self, gain: u32) -> Result<()> {
        if gain > 3 {
            return Err(DetectiveXError::invalid_parameter(
                "fast_gain",
                format!("must be in 0..=3, got {gain}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_FAST,
            gain,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the fine gain multiplier (`SET_GAIN_FINE`, `0x0036`, step `1 / 196608`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `gain` is non-finite or out of range, or
    /// transport/protocol/device errors.
    pub async fn set_fine_gain(&self, gain: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        let (raw, outcome) = protocol::encode_fine_gain(gain, inner.fine_gain_min_raw)?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_FINE,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the amplifier input signal polarity (`SET_GAIN_POSITIVE` `0x0038` / `SET_GAIN_NEGATIVE` `0x0037`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_input_polarity(&self, polarity: Polarity) -> Result<()> {
        let cmd = match polarity {
            Polarity::Positive => opcodes::SET_GAIN_POSITIVE,
            Polarity::Negative => opcodes::SET_GAIN_NEGATIVE,
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Enables or disables the low-frequency rejecter (`ENABLE_LFR` `0x012A` / `DISABLE_LFR` `0x012B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_lfr(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_LFR
        } else {
            opcodes::DISABLE_LFR
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Sets the lower-level discriminator channel (`SET_LLDISCRIMINATOR`, `0x0040`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `channel >= conversion_gain`, or transport/device errors.
    pub async fn set_lld(&self, channel: u32) -> Result<()> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let conv_gain = inner.ensure_conversion_gain(retry).await?;
        let validated = protocol::validate_discriminator_channel("lld", channel, conv_gain)?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_LLDISCRIMINATOR,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the manual pole-zero DAC value (`0..=4095`, `SET_PZADJUST`, `0x0046`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `value > 4095`, or transport/protocol/device errors.
    pub async fn set_pole_zero(&self, value: u32) -> Result<()> {
        if value > 4_095 {
            return Err(DetectiveXError::invalid_parameter(
                "pole_zero",
                format!("must be in 0..=4095, got {value}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_PZADJUST,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the upper-level discriminator channel (`SET_ULDISCRIMINATOR`, `0x0058`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `channel >= conversion_gain`, or transport/device errors.
    pub async fn set_uld(&self, channel: u32) -> Result<()> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let conv_gain = inner.ensure_conversion_gain(retry).await?;
        let validated = protocol::validate_discriminator_channel("uld", channel, conv_gain)?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_ULDISCRIMINATOR,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Starts automatic pole-zero adjustment (`START_PZADJUST_AUTOMATIC`, `0x00A8`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn start_auto_pz(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::START_PZADJUST_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Stops automatic pole-zero adjustment (`STOP_PZADJUST_AUTOMATIC`, `0x00AB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn stop_auto_pz(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::STOP_PZADJUST_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the upper-level discriminator channel (`SHOW_ULDISCRIMINATOR`, `0x009D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn uld(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_ULDISCRIMINATOR, retry).await
    }
}

// ============================================================================
// 3. ShapingControl
// ============================================================================

impl<T: UsbTransport> ShapingControl<'_, T> {
    /// Queries the charge-collection delay in microseconds (`SHOW_DELAY_COLLECTION`, `0x006B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn collection_delay(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_DELAY_COLLECTION, retry)
            .await?;
        drop(inner);
        Ok(protocol::decode_collection_delay_us(raw))
    }

    /// Queries the flat-top correction factor (`SHOW_CORRECTION_FLATTOP`, `0x0064`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn flat_top_correction(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CORRECTION_FLATTOP,
            retry,
        )
        .await?;
        drop(inner);
        Ok(protocol::decode_flattop_correction(raw))
    }

    /// Queries the trapezoidal shaping flat-top duration in microseconds (`SHOW_SHAPING_FLATTOP`, `0x008E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn flat_top_us(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_SHAPING_FLATTOP, retry).await?;
        drop(inner);
        Ok(protocol::decode_shaping_flattop_us(raw))
    }

    /// Returns the minimum permitted shaping rise time in microseconds for this instrument
    /// (`3.2 µs` for `IDM-200` with `version[3] == 'M'`; `0.8 µs` for all other variants).
    ///
    /// # Errors
    /// Returns transport/protocol errors if `IDM-200` firmware version must be queried lazily.
    pub async fn rise_time_min_us(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let variant = self.client.variant();
        let mut inner = self.client.inner.lock().await;
        let version = inner.ensure_version_for_shaping(variant, retry).await?;
        drop(inner);
        Ok(protocol::shaping_risetime_min_us(
            variant,
            version.as_deref(),
        ))
    }

    /// Queries the trapezoidal shaping rise time in microseconds (`SHOW_SHAPING_RISETIME`, `0x008F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn rise_time_us(&self) -> Result<f64> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_SHAPING_RISETIME, retry)
            .await?;
        drop(inner);
        Ok(protocol::decode_shaping_risetime_us(raw))
    }

    /// Sets the all-shaping correction factor (`-1.0..=0.9921875`, step `1/128`,
    /// `SET_CORRECTION_ALL`, `0x0028`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if out of range or non-finite, or transport/device errors.
    pub async fn set_all_correction(&self, correction: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = protocol::encode_flattop_correction(correction)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_CORRECTION_ALL,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the charge-collection delay (`0.2..=6.3 µs`, step `0.1 µs`,
    /// `SET_DELAY_COLLECTION`, `0x0030`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `delay_us` is outside `0.2..=6.3`, or
    /// transport/protocol/device errors.
    pub async fn set_collection_delay(&self, delay_us: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = protocol::encode_collection_delay_us(delay_us)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_DELAY_COLLECTION,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the flat-top correction factor (`-1.0..=0.9921875`, step `1/128`,
    /// `SET_CORRECTION_FLATTOP`, `0x0029`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if out of range or non-finite, or transport/device errors.
    pub async fn set_flat_top_correction(&self, correction: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = protocol::encode_flattop_correction(correction)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_CORRECTION_FLATTOP,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the trapezoidal shaping flat-top duration (`0.3..=2.4 µs`, step `0.1 µs`,
    /// `SET_SHAPING_FLATTOP`, `0x004A`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `flat_top_us` is outside `0.3..=2.4`, or
    /// transport/protocol/device errors.
    pub async fn set_flat_top_us(&self, flat_top_us: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = protocol::encode_shaping_flattop_us(flat_top_us)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_SHAPING_FLATTOP,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the trapezoidal shaping rise time in microseconds (`SET_SHAPING_RISETIME`, `0x004B`).
    ///
    /// Enforces `3.2..=23.0 µs` on `IDM-200` with `version[3] == 'M'`, and `0.8..=23.0 µs`
    /// (step `0.2 µs`) on all other Detective-family units.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `rise_time_us` is non-finite or outside the
    /// hardware variant's range, or transport/protocol/device errors.
    pub async fn set_rise_time_us(&self, rise_time_us: f64) -> Result<RoundedOutcome<f64>> {
        let retry = self.client.idempotent_retry();
        let variant = self.client.variant();
        let mut inner = self.client.inner.lock().await;
        let version = inner.ensure_version_for_shaping(variant, retry).await?;
        let (raw, outcome) =
            protocol::encode_shaping_risetime_us(rise_time_us, variant, version.as_deref())?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_SHAPING_RISETIME,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Starts automatic flat-top adjustment (`START_FLATTOP_AUTOMATIC`, `0x00A6`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn start_auto_flat_top(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::START_FLATTOP_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Starts shaping optimization (`START_OPTIMIZE`, `0x00A7`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn start_optimize(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::START_OPTIMIZE,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Stops shaping optimization (`STOP_OPTIMIZE` `0x00AA` followed by `STOP_PZADJUST_AUTOMATIC` `0x00AB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn stop_optimize(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::STOP_OPTIMIZE,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::STOP_PZADJUST_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }
}

// ============================================================================
// 4. GateControl
// ============================================================================

impl<T: UsbTransport> GateControl<'_, T> {
    /// Queries the active hardware gate mode (`SHOW_GATE`, `0x00F2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn mode(&self) -> Result<GateMode> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_gate(&mut inner.transport, retry).await
    }

    /// Queries whether gate routing is enabled (`SHOW_GATE_ROUTE`, `0x00B9`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn route(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_GATE_ROUTE, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Sets the hardware gate mode (`Off`, `Coincident`, `Anticoincident`, or `Inhibit`).
    ///
    /// Emits strictly a single USB command (`0x00EF` / `0x00F0` / `0x00F1` / `0x0116`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_mode(&self, mode: GateMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_gate(&mut inner.transport, mode, RetryPolicy::NonIdempotent).await
    }

    /// Enables or disables gate routing (`ENABLE_GATE_ROUTE` `0x00B7` / `DISABLE_GATE_ROUTE` `0x00B8`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_route(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_GATE_ROUTE
        } else {
            opcodes::DISABLE_GATE_ROUTE
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }
}

// ============================================================================
// 5. PresetControl
// ============================================================================

impl<T: UsbTransport> PresetControl<'_, T> {
    /// Clears all acquisition presets (`CLEAR_PRESETS`, `0x0006`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::CLEAR_PRESETS,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Clears the MDA preset for `slot` (`CLEAR_MDA_PRESET`, `0x00E3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_mda(&self, slot: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::CLEAR_MDA_PRESET,
            slot,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the integral count preset (`SHOW_INTEGRAL_PRESET`, `0x007A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn integral(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_INTEGRAL_PRESET, retry).await
    }

    /// Queries the live-time preset (`None` when disabled / zero, `SHOW_LIVE_PRESET`, `0x007F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn live_time(&self) -> Result<Option<Duration>> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_LIVE_PRESET, retry).await?;
        drop(inner);
        Ok(if ticks == 0 {
            None
        } else {
            Some(protocol::ticks_to_duration(ticks))
        })
    }

    /// Queries remaining live time (`SHOW_LIVE_REMAINING`, `0x0080`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn live_time_remaining(&self) -> Result<Duration> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_LIVE_REMAINING, retry).await?;
        drop(inner);
        Ok(protocol::ticks_to_duration(ticks))
    }

    /// Queries the configured MDA preset for `slot` (`SHOW_MDA_PRESET`, `0x00E5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn mda(&self, slot: u32) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32_with_arg(&mut inner.transport, opcodes::SHOW_MDA_PRESET, slot, retry)
            .await
    }

    /// Queries whether the overflow preset is enabled (`SHOW_OVERFLOW_PRESET`, `0x00B5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn overflow(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_OVERFLOW_PRESET, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the peak count preset (`SHOW_PEAK_PRESET`, `0x0088`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn peak(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_PEAK_PRESET, retry).await
    }

    /// Queries the real-time preset (`None` when disabled / zero, `SHOW_TRUE_PRESET`, `0x009B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn real_time(&self) -> Result<Option<Duration>> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_TRUE_PRESET, retry).await?;
        drop(inner);
        Ok(if ticks == 0 {
            None
        } else {
            Some(protocol::ticks_to_duration(ticks))
        })
    }

    /// Queries remaining real time (`SHOW_TRUE_REMAINING`, `0x009C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn real_time_remaining(&self) -> Result<Duration> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_TRUE_REMAINING, retry).await?;
        drop(inner);
        Ok(protocol::ticks_to_duration(ticks))
    }

    /// Sets the integral count preset (`SET_INTEGRAL_PRESET`, `0x003C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_integral(&self, counts: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_INTEGRAL_PRESET,
            counts,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the live-time preset (`SET_LIVE_PRESET`, `0x003F`, quantized to `20 ms` ticks).
    ///
    /// Passing [`Duration::ZERO`] disables the live-time preset.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `duration` overflows 32-bit `20 ms` ticks, or
    /// transport/protocol/device errors.
    pub async fn set_live_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = protocol::duration_to_ticks(duration)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_LIVE_PRESET,
            ticks,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets a Minimum Detectable Activity (MDA) preset for `slot` (`SET_MDA_PRESET`, `0x00E2`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `value` is non-finite, or transport/device errors.
    pub async fn set_mda(&self, value: f32, slot: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_f32_u32(
            &mut inner.transport,
            opcodes::SET_MDA_PRESET,
            value,
            slot,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Enables or disables the overflow preset (`0x0017` / `0x00B4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_overflow(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_OVERFLOW_PRESET
        } else {
            opcodes::DISABLE_OVERFLOW_PRESET
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Sets the peak count preset (`SET_PEAK_PRESET`, `0x0045`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_peak(&self, counts: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_PEAK_PRESET,
            counts,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the real-time (true-time) preset (`SET_TRUE_PRESET`, `0x0057`, quantized to `20 ms` ticks).
    ///
    /// Passing [`Duration::ZERO`] disables the real-time preset.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `duration` overflows 32-bit `20 ms` ticks, or
    /// transport/protocol/device errors.
    pub async fn set_real_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = protocol::duration_to_ticks(duration)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_TRUE_PRESET,
            ticks,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the statistical uncertainty preset (`SET_UNCERTAINTY_PRESET`, `0x00EA`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `value` is non-finite, or transport/device errors.
    pub async fn set_uncertainty(&self, value: f32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_f32(
            &mut inner.transport,
            opcodes::SET_UNCERTAINTY_PRESET,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the statistical uncertainty ROI `(start, width)` (`SET_ROI_UNCERTAINTY`, `0x00EC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_uncertainty_roi(&self, start: u32, width: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::SET_ROI_UNCERTAINTY,
            start,
            width,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries live-time and real-time presets (`SHOW_LIVE_PRESET` `0x007F`, `SHOW_TRUE_PRESET` `0x009B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<Presets> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let live_ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_LIVE_PRESET, retry).await?;
        let true_ticks =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_TRUE_PRESET, retry).await?;
        drop(inner);
        Ok(Presets {
            live_time: if live_ticks == 0 {
                None
            } else {
                Some(protocol::ticks_to_duration(live_ticks))
            },
            real_time: if true_ticks == 0 {
                None
            } else {
                Some(protocol::ticks_to_duration(true_ticks))
            },
        })
    }

    /// Queries the statistical uncertainty preset (`SHOW_UNCERTAINTY_PRESET`, `0x00EB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn uncertainty(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(
            &mut inner.transport,
            opcodes::SHOW_UNCERTAINTY_PRESET,
            retry,
        )
        .await
    }

    /// Queries the statistical uncertainty ROI `(start, width)` (`SHOW_ROI_UNCERTAINTY`, `0x00ED`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn uncertainty_roi(&self) -> Result<(u32, u32)> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_ROI_UNCERTAINTY, retry).await
    }
}

// ============================================================================
// 6. StabilizerControl
// ============================================================================

impl<T: UsbTransport> StabilizerControl<'_, T> {
    /// Disables the gain stabilizer (`DISABLE_GAIN_STABILIZATION`, `0x000B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn disable_gain(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DISABLE_GAIN_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Disables the zero stabilizer (`DISABLE_ZERO_STABILIZATION`, `0x0012`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn disable_zero(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DISABLE_ZERO_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Enables the gain stabilizer (`ENABLE_GAIN_STABILIZATION`, `0x0014`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn enable_gain(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::ENABLE_GAIN_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Enables the zero stabilizer (`ENABLE_ZERO_STABILIZATION`, `0x001C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn enable_zero(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::ENABLE_ZERO_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the gain stabilizer adjustment value (`SHOW_GAIN_ADJUSTMENT`, `0x006D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn gain_adjustment(&self) -> Result<i32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_i32(&mut inner.transport, opcodes::SHOW_GAIN_ADJUSTMENT, retry).await
    }

    /// Queries the gain stabilizer preset (`SHOW_GAIN_PRESET`, `0x0073`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn gain_preset(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_PRESET, retry).await
    }

    /// Initializes/resets the gain stabilizer (`INIT_GAIN_STABILIZATION`, `0x001E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn init_gain(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::INIT_GAIN_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Initializes/resets the zero stabilizer (`INIT_ZERO_STABILIZATION`, `0x001F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn init_zero(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::INIT_ZERO_STABILIZATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the peak alignment `(mode, value)` (`SHOW_PEAK_ALIGNMENT`, `0x0101`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn peak_alignment(&self) -> Result<(PeakAlignmentMode, u32)> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (mode_raw, value) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_PEAK_ALIGNMENT, retry)
                .await?;
        drop(inner);
        Ok((PeakAlignmentMode::from_wire(mode_raw), value))
    }

    /// Sets the gain stabilizer adjustment value (`-65535..=65535`, `SET_GAIN_ADJUSTMENT`, `0x0032`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `adjustment` is outside `-65535..=65535`, or
    /// transport/protocol/device errors.
    pub async fn set_gain_adjustment(&self, adjustment: i32) -> Result<()> {
        if !(-0xFFFF_i32..=0xFFFF_i32).contains(&adjustment) {
            return Err(DetectiveXError::invalid_parameter(
                "gain_adjustment",
                format!("must be in -65535..=65535, got {adjustment}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_i32(
            &mut inner.transport,
            opcodes::SET_GAIN_ADJUSTMENT,
            adjustment,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the gain stabilizer preset (`SET_GAIN_PRESET`, `0x0039`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_gain_preset(&self, preset: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_PRESET,
            preset,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Configures the gain stabilizer peak window `(center, width)` (`0x0033` + `0x003A`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `center` or `width` violates the active conversion
    /// gain bounds, or transport/protocol/device errors.
    pub async fn set_gain_window(&self, center: u16, width: u16) -> Result<()> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let conv_gain = inner.ensure_conversion_gain(retry).await?;
        protocol::validate_stabilizer_window(center, width, conv_gain)?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_CHANNEL,
            u32::from(center),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_GAIN_WIDTH,
            u32::from(width),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the peak alignment mode (`Auto` or `Manual`, `SET_PEAK_ALIGNMENT`, `0x0100`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_peak_alignment(&self, mode: PeakAlignmentMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_PEAK_ALIGNMENT,
            mode.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the zero stabilizer adjustment value (`-65535..=65535`, `SET_ZERO_ADJUSTMENT`, `0x0059`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `adjustment` is outside `-65535..=65535`, or
    /// transport/protocol/device errors.
    pub async fn set_zero_adjustment(&self, adjustment: i32) -> Result<()> {
        if !(-0xFFFF_i32..=0xFFFF_i32).contains(&adjustment) {
            return Err(DetectiveXError::invalid_parameter(
                "zero_adjustment",
                format!("must be in -65535..=65535, got {adjustment}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_i32(
            &mut inner.transport,
            opcodes::SET_ZERO_ADJUSTMENT,
            adjustment,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the zero stabilizer preset (`SET_ZERO_PRESET`, `0x005B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_zero_preset(&self, preset: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_ZERO_PRESET,
            preset,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Configures the zero stabilizer peak window `(center, width)` (`0x005A` + `0x005C`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `center` or `width` violates the active conversion
    /// gain bounds, or transport/protocol/device errors.
    pub async fn set_zero_window(&self, center: u16, width: u16) -> Result<()> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let conv_gain = inner.ensure_conversion_gain(retry).await?;
        protocol::validate_stabilizer_window(center, width, conv_gain)?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_ZERO_CHANNEL,
            u32::from(center),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_ZERO_WIDTH,
            u32::from(width),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries combined gain and zero stabilizer status (`StabilizerStatus`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<StabilizerStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let gain_en = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_GAIN_STABILIZATION,
            retry,
        )
        .await?;
        let gain_ch =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_CHANNEL, retry).await?;
        let gain_w =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_GAIN_WIDTH, retry).await?;
        let zero_en = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_ZERO_STABILIZATION,
            retry,
        )
        .await?;
        let zero_ch =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_ZERO_CHANNEL, retry).await?;
        let zero_w =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_ZERO_WIDTH, retry).await?;
        drop(inner);

        Ok(StabilizerStatus {
            gain: StabilizerWindow {
                enabled: gain_en != 0,
                center_channel: u16::try_from(gain_ch).map_err(|_err| {
                    DetectiveXError::Protocol(format!(
                        "gain stabilizer channel out of u16 range: {gain_ch}"
                    ))
                })?,
                width_channels: u16::try_from(gain_w).map_err(|_err| {
                    DetectiveXError::Protocol(format!(
                        "gain stabilizer width out of u16 range: {gain_w}"
                    ))
                })?,
            },
            zero: StabilizerWindow {
                enabled: zero_en != 0,
                center_channel: u16::try_from(zero_ch).map_err(|_err| {
                    DetectiveXError::Protocol(format!(
                        "zero stabilizer channel out of u16 range: {zero_ch}"
                    ))
                })?,
                width_channels: u16::try_from(zero_w).map_err(|_err| {
                    DetectiveXError::Protocol(format!(
                        "zero stabilizer width out of u16 range: {zero_w}"
                    ))
                })?,
            },
        })
    }

    /// Queries the zero stabilizer adjustment value (`SHOW_ZERO_ADJUSTMENT`, `0x00A0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn zero_adjustment(&self) -> Result<i32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_i32(&mut inner.transport, opcodes::SHOW_ZERO_ADJUSTMENT, retry).await
    }

    /// Queries the zero stabilizer preset (`SHOW_ZERO_PRESET`, `0x00A2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn zero_preset(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_ZERO_PRESET, retry).await
    }
}

// ============================================================================
// 7. CoolerControl
// ============================================================================

impl<T: UsbTransport> CoolerControl<'_, T> {
    /// Queries the battery charge/life reading (`SHOW_BATTERY_LIFE`, `0x016A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn battery_life(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_arg(&mut inner.transport, opcodes::SHOW_BATTERY_LIFE, 0, retry)
            .await
    }

    /// Queries a count-rate meter channel (`SHOW_CRM`, `0x0066`).
    ///
    /// Index `3` is supported only on `Detective-X` (`0x003F`) and `Detective-X Board` (`0x003E`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] for index `3` on legacy variants,
    /// [`DetectiveXError::InvalidParameter`] for index `> 3`, or transport/protocol/device errors.
    pub async fn count_rate_meter(&self, index: u32) -> Result<u32> {
        let validated = protocol::validate_crm_index(self.client.variant(), index)?;
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_arg(&mut inner.transport, opcodes::SHOW_CRM, validated, retry)
            .await
    }

    /// Queries the HPGe crystal temperature in degrees Celsius (`CoolerStatus::detector_temp - 273.15`).
    ///
    /// Returns `Ok(None)` when the reported Kelvin temperature is non-positive or non-finite,
    /// matching [`Self::telemetry`], [`crate::HttpTelemetryControl::crystal_temperature_c`],
    /// and [`crate::DetectiveX::crystal_temperature_c`]. Falls back to
    /// `SHOW_DETECTOR_TEMPERATURE` (`0x00FC`) if `SHOW_VMON_BINARY 9` is rejected by older firmware.
    ///
    /// # Errors
    /// Returns transport, protocol, or device errors.
    pub async fn crystal_temperature_c(&self) -> Result<Option<f64>> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let temp_k = match protocol::query_cooler_status(&mut inner.transport, retry).await {
            Ok(status) => status.detector_temp,
            Err(DetectiveXError::CommandRejected { .. }) => f64::from(
                protocol::query_f32(
                    &mut inner.transport,
                    opcodes::SHOW_DETECTOR_TEMPERATURE,
                    retry,
                )
                .await?,
            ),
            Err(err) => return Err(err),
        };
        drop(inner);
        if !temp_k.is_finite() || temp_k <= 0.0_f64 {
            return Ok(None);
        }
        Ok(Some(temp_k - 273.15_f64))
    }

    /// Queries the raw HPGe detector temperature (`f32`) via `SHOW_DETECTOR_TEMPERATURE` (`0x00FC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn detector_temperature_k(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(
            &mut inner.transport,
            opcodes::SHOW_DETECTOR_TEMPERATURE,
            retry,
        )
        .await
    }

    /// Disables cryocooler power (`DISABLE_COOLER`, `0x0169`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn disable(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DISABLE_COOLER,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the instantaneous dose rate (`SHOW_DOSE`, `0x014A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn dose_rate(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(&mut inner.transport, opcodes::SHOW_DOSE, retry).await
    }

    /// Queries the current cryocooler drive voltage in volts from [`CoolerStatus::cooler_drive_voltage`].
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn drive_voltage(&self) -> Result<f64> {
        Ok(self.status().await?.cooler_drive_voltage)
    }

    /// Enables cryocooler power (`ENABLE_COOLER`, `0x0168`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn enable(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::ENABLE_COOLER,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the raw GPS coordinate string (`SHOW_GPS`, `0x01BC`) and parses a validated [`GpsFix`].
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn gps(&self) -> Result<Option<GpsFix>> {
        let raw = self.gps_raw(0).await?;
        Ok(parse_usb_gps_fix(&raw))
    }

    /// Queries the raw ASCII GPS string for `index` (`SHOW_GPS`, `0x01BC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn gps_raw(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_GPS,
            index,
            0x80,
            retry,
        )
        .await
    }

    /// Queries the 47-byte big-endian [`HprdsStatus`] telemetry struct for index `0`
    /// (`SHOW_HPRDS_BINARY`, `0x01CC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn hprds(&self) -> Result<HprdsStatus> {
        self.hprds_at(0).await
    }

    /// Queries the 47-byte big-endian [`HprdsStatus`] telemetry struct for `index`
    /// (`SHOW_HPRDS_BINARY`, `0x01CC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn hprds_at(&self, index: u32) -> Result<HprdsStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_hprds(&mut inner.transport, index, retry).await
    }

    /// Queries the ASCII HPRDS status string for `index` (`SHOW_HPRDS`, `0x0193`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn hprds_text(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_HPRDS,
            index,
            0x80,
            retry,
        )
        .await
    }

    /// Queries whether cryocooler power is enabled (`SHOW_COOLER`, `0x0167`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn is_enabled(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_COOLER, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the neutron detector count (`SHOW_NEUTRON_COUNT`, `0x0180`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn neutron_count(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_NEUTRON_COUNT, retry).await
    }

    /// Queries the neutron detector HV bias (`SHOW_HV_NEUTRON`, `0x01C1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn neutron_hv(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(&mut inner.transport, opcodes::SHOW_HV_NEUTRON, retry).await
    }

    /// Queries the neutron count-rate meter (`SHOW_CRM 2`, `0x0066`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn neutron_rate(&self) -> Result<u32> {
        self.count_rate_meter(2).await
    }

    /// Queries the neutron detector temperature (`SHOW_TEMPERATURE_NEUTRON`, `0x01C2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn neutron_temperature(&self) -> Result<f32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32(
            &mut inner.transport,
            opcodes::SHOW_TEMPERATURE_NEUTRON,
            retry,
        )
        .await
    }

    /// Sets the manual cryocooler drive voltage (`0.0..=12.5` V -> `0..=12500` mV, `SET_VOLTAGE_COOLER`, `0x01A7`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=12.5` V,
    /// or transport/protocol/device errors.
    pub async fn set_drive_voltage(&self, volts: f64) -> Result<RoundedOutcome<f64>> {
        let (mv, outcome) = protocol::encode_cooler_drive_volts(volts)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_VOLTAGE_COOLER,
            mv,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the cryocooler temperature setpoint in Kelvin (`90..=150` K, `SET_SETPOINT_COOLER`, `0x015F`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `kelvin` is outside `90..=150` K, or
    /// transport/protocol/device errors.
    pub async fn set_setpoint(&self, kelvin: u32) -> Result<()> {
        if !(90..=150).contains(&kelvin) {
            return Err(DetectiveXError::invalid_parameter(
                "cooler_setpoint_k",
                format!("must be in 90..=150 K, got {kelvin}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_SETPOINT_COOLER,
            kelvin,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the full 196-byte big-endian [`CoolerStatus`] struct (`SHOW_VMON_BINARY 9`, `0x01CB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<CoolerStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_cooler_status(&mut inner.transport, retry).await
    }

    /// Queries the ASCII cryocooler status summary string (`SHOW_STATUS_COOLER`, `0x0189`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status_text(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string(
            &mut inner.transport,
            opcodes::SHOW_STATUS_COOLER,
            0x80,
            retry,
        )
        .await
    }

    /// Queries a shared [`CrystalTelemetry`] snapshot combining crystal temperature (°C),
    /// optional battery percentage, and optional validated WGS-84 GPS fix.
    ///
    /// Falls back to `SHOW_DETECTOR_TEMPERATURE` (`0x00FC`) when `SHOW_VMON_BINARY 9` is rejected.
    /// Missing battery or GPS support (`DetectiveXError::CommandRejected`) maps gracefully to `None`.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn telemetry(&self) -> Result<CrystalTelemetry> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;

        let temp_k = match protocol::query_cooler_status(&mut inner.transport, retry).await {
            Ok(cooler) => Some(cooler.detector_temp),
            Err(DetectiveXError::CommandRejected { .. }) => {
                match protocol::query_f32(
                    &mut inner.transport,
                    opcodes::SHOW_DETECTOR_TEMPERATURE,
                    retry,
                )
                .await
                {
                    Ok(temp_f32) => Some(f64::from(temp_f32)),
                    Err(DetectiveXError::CommandRejected { .. }) => None,
                    Err(err) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };
        let crystal_temp_c = match temp_k {
            Some(temp_k_val) if temp_k_val.is_finite() && temp_k_val > 0.0_f64 => {
                Some(temp_k_val - 273.15_f64)
            }
            _ => None,
        };

        let battery_pct = match protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_BATTERY_LIFE,
            0,
            retry,
        )
        .await
        {
            Ok(val) => Some(u8::try_from(val.min(100)).unwrap_or(100)),
            Err(DetectiveXError::CommandRejected { .. }) => None,
            Err(err) => return Err(err),
        };

        let gps = match protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_GPS,
            0,
            0x80,
            retry,
        )
        .await
        {
            Ok(raw) => parse_usb_gps_fix(&raw),
            Err(DetectiveXError::CommandRejected { .. }) => None,
            Err(err) => return Err(err),
        };
        drop(inner);

        Ok(CrystalTelemetry {
            battery_pct,
            crystal_temp_c,
            gps,
        })
    }

    /// Queries the cooler controller firmware version string (`SHOW_VERSION_COOLER`, `0x01BB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn version(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string(
            &mut inner.transport,
            opcodes::SHOW_VERSION_COOLER,
            0x80,
            retry,
        )
        .await
    }

    /// Queries the 94-byte big-endian [`Vmon3Status`] telemetry struct (`SHOW_VMON_BINARY 3`, `0x01CB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn vmon3(&self) -> Result<Vmon3Status> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_vmon3(&mut inner.transport, retry).await
    }

    /// Queries the ASCII voltage-monitor telemetry string for `index` (`SHOW_VMON`, `0x0158`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn vmon_text(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_VMON,
            index,
            0x80,
            retry,
        )
        .await
    }
}

// ============================================================================
// 8. NuclideControl
// ============================================================================

impl<T: UsbTransport> NuclideControl<'_, T> {
    /// Queries whether automatic energy calibration is enabled (`SHOW_CALIBRATION_AUTOMATIC`, `0x015B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn auto_calibration(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CALIBRATION_AUTOMATIC,
            retry,
        )
        .await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the boolean identifier flag for `index` (`SHOW_BOOLEAN_IDENTIFIER`, `0x0147`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn boolean_identifier(&self, index: u32) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_BOOLEAN_IDENTIFIER,
            index,
            retry,
        )
        .await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the automatic calibration interval (`SHOW_CALIBRATION_INTERVAL`, `0x015C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn calibration_interval(&self) -> Result<CalibrationInterval> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CALIBRATION_INTERVAL,
            retry,
        )
        .await?;
        drop(inner);
        CalibrationInterval::from_wire(raw)
    }

    /// Clears all on-board nuclide library entries (`CLEAR_NUCLIDE_ALL`, `0x00D0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_nuclides(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::CLEAR_NUCLIDE_ALL,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Disables automatic energy calibration (`DISABLE_CALIBRATION_AUTOMATIC`, `0x015A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn disable_auto_calibration(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DISABLE_CALIBRATION_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Enables automatic energy calibration (`ENABLE_CALIBRATION_AUTOMATIC`, `0x0159`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn enable_auto_calibration(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::ENABLE_CALIBRATION_AUTOMATIC,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Triggers an on-board nuclide identification pass (`DO_ID`, `0x016B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn identify(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::DO_ID,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the 3-float integral identifier tuple for `index` (`SHOW_INTEGRAL_IDENTIFIER`, `0x0148`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn integral_identifier(&self, index: u32) -> Result<[f32; 3]> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32x3_with_arg(
            &mut inner.transport,
            opcodes::SHOW_INTEGRAL_IDENTIFIER,
            index,
            retry,
        )
        .await
    }

    /// Queries an identified isotope name by `index` (`SHOW_ISOTOPE`, `0x01A2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn isotope(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_ISOTOPE,
            index,
            0x80,
            retry,
        )
        .await
    }

    /// Queries the number of identified isotopes (`SHOW_ISOTOPE_COUNT`, `0x01A1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn isotope_count(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_ISOTOPE_COUNT, retry).await
    }

    /// Queries all currently identified isotope names (`0..isotope_count`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if the device reports more than `256` isotopes, or
    /// transport/protocol/device errors.
    pub async fn isotopes(&self) -> Result<Vec<String>> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let count =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_ISOTOPE_COUNT, retry).await?;
        if count > MAX_NUCLIDE_LIST_ITEMS {
            return Err(DetectiveXError::Protocol(format!(
                "SHOW_ISOTOPE_COUNT ({count}) exceeds safety cap ({MAX_NUCLIDE_LIST_ITEMS})"
            )));
        }
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            out.push(
                protocol::query_string_with_arg(
                    &mut inner.transport,
                    opcodes::SHOW_ISOTOPE,
                    idx,
                    0x80,
                    retry,
                )
                .await?,
            );
        }
        drop(inner);
        Ok(out)
    }

    /// Queries the 3-float line identifier tuple for `index` (`SHOW_LINE_IDENTIFIER`, `0x0146`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn line_identifier(&self, index: u32) -> Result<[f32; 3]> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32x3_with_arg(
            &mut inner.transport,
            opcodes::SHOW_LINE_IDENTIFIER,
            index,
            retry,
        )
        .await
    }

    /// Queries the nuclide identifier mode (`SHOW_MODE_IDENTIFIER`, `0x01CA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn mode(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_MODE_IDENTIFIER, retry).await
    }

    /// Queries the 3-float ratio identifier tuple for `index` (`SHOW_RATIO_IDENTIFIER`, `0x0149`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn ratio_identifier(&self, index: u32) -> Result<[f32; 3]> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_f32x3_with_arg(
            &mut inner.transport,
            opcodes::SHOW_RATIO_IDENTIFIER,
            index,
            retry,
        )
        .await
    }

    /// Queries all nuclide identification report lines (`SHOW_REPORT_LINES(0)` + `SHOW_REPORT`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if the device reports more than `256` lines, or
    /// transport/protocol/device errors.
    pub async fn report(&self) -> Result<Vec<String>> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let count = protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_REPORT_LINES,
            0,
            retry,
        )
        .await?;
        if count > MAX_NUCLIDE_LIST_ITEMS {
            return Err(DetectiveXError::Protocol(format!(
                "SHOW_REPORT_LINES ({count}) exceeds safety cap ({MAX_NUCLIDE_LIST_ITEMS})"
            )));
        }
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            out.push(
                protocol::query_string_with_arg(
                    &mut inner.transport,
                    opcodes::SHOW_REPORT,
                    idx,
                    0x100,
                    retry,
                )
                .await?,
            );
        }
        drop(inner);
        Ok(out)
    }

    /// Queries a single nuclide identification report line by `index` (`SHOW_REPORT`, `0x016C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn report_line(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_REPORT,
            index,
            0x100,
            retry,
        )
        .await
    }

    /// Queries the number of nuclide identification report lines for `index` (`SHOW_REPORT_LINES`, `0x016D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn report_line_count(&self, index: u32) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_REPORT_LINES,
            index,
            retry,
        )
        .await
    }

    /// Restores the saved calibration (`RESTORE_CALIBRATION`, `0x017B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn restore_calibration(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::RESTORE_CALIBRATION,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Restores the factory calibration (`SET_CALIBRATION_FACTORY`, `0x014D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn restore_factory_calibration(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::SET_CALIBRATION_FACTORY,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the automatic calibration interval (`SET_CALIBRATION_INTERVAL`, `0x015D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_calibration_interval(&self, interval: CalibrationInterval) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_CALIBRATION_INTERVAL,
            interval.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the nuclide identifier mode (`0..=1`, `SET_MODE_IDENTIFIER`, `0x01C9`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `mode > 1`, or transport/protocol/device errors.
    pub async fn set_mode(&self, mode: u32) -> Result<()> {
        if mode > 1 {
            return Err(DetectiveXError::invalid_parameter(
                "nuclide_id_mode",
                format!("must be in 0..=1, got {mode}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_MODE_IDENTIFIER,
            mode,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries a combined [`NuclideIdStatus`] snapshot.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<NuclideIdStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let mode =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_MODE_IDENTIFIER, retry).await?;
        let version = protocol::query_string(
            &mut inner.transport,
            opcodes::SHOW_VERSION_IDENTIFIER,
            0x80,
            retry,
        )
        .await?;
        let isotope_count =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_ISOTOPE_COUNT, retry).await?;
        let report_lines = protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_REPORT_LINES,
            0,
            retry,
        )
        .await?;
        let auto_cal = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CALIBRATION_AUTOMATIC,
            retry,
        )
        .await?;
        let cal_interval_raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CALIBRATION_INTERVAL,
            retry,
        )
        .await?;
        drop(inner);
        let calibration_interval = CalibrationInterval::from_wire(cal_interval_raw)?;

        Ok(NuclideIdStatus {
            mode,
            version,
            isotope_count,
            report_lines,
            auto_calibration_enabled: auto_cal != 0,
            calibration_interval,
        })
    }
}

// ============================================================================
// 9. AudioControl
// ============================================================================

impl<T: UsbTransport> AudioControl<'_, T> {
    /// Queries whether the audio clicker is enabled (`SHOW_CLICKER`, `0x0139`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clicker_enabled(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_CLICKER, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the audio clicker sensitivity (`SHOW_CLICKER_SENSITIVITY`, `0x013B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clicker_sensitivity(&self) -> Result<ClickerSensitivity> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_CLICKER_SENSITIVITY,
            retry,
        )
        .await?;
        drop(inner);
        ClickerSensitivity::from_wire(raw)
    }

    /// Queries the headphone output volume (`SHOW_HEADPHONE_VOLUME`, `0x0132`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn headphone_volume(&self) -> Result<AudioVolume> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_HEADPHONE_VOLUME, retry)
            .await?;
        drop(inner);
        AudioVolume::from_wire(raw)
    }

    /// Enables or disables the audio clicker (`ENABLE_CLICKER` `0x0137` / `DISABLE_CLICKER` `0x0138`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_clicker_enabled(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_CLICKER
        } else {
            opcodes::DISABLE_CLICKER
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Sets the audio clicker sensitivity (`SET_CLICKER_SENSITIVITY`, `0x013A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_clicker_sensitivity(&self, sensitivity: ClickerSensitivity) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_CLICKER_SENSITIVITY,
            sensitivity.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the headphone output volume (`SET_HEADPHONE_VOLUME`, `0x0131`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_headphone_volume(&self, volume: AudioVolume) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_HEADPHONE_VOLUME,
            volume.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the speaker output volume (`SET_SPEAKER_VOLUME`, `0x0134`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_speaker_volume(&self, volume: AudioVolume) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_SPEAKER_VOLUME,
            volume.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the speaker output volume (`SHOW_SPEAKER_VOLUME`, `0x0135`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn speaker_volume(&self) -> Result<AudioVolume> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_SPEAKER_VOLUME, retry).await?;
        drop(inner);
        AudioVolume::from_wire(raw)
    }
}

// ============================================================================
// 10. AcquisitionControl
// ============================================================================

impl<T: UsbTransport> AcquisitionControl<'_, T> {
    /// Clears spectrum channel counts and live/real counters (`CLEAR`, `0x0002`, `0..32768`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::CLEAR,
            0,
            MAX_TOTAL_PHA_CHANNELS_U32,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Clears spectrum counts, ROIs, counters, and presets (`CLEAR_ALL`, `0x0003`, `0..32768`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::CLEAR_ALL,
            0,
            MAX_TOTAL_PHA_CHANNELS_U32,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Clears live and real acquisition timers (`CLEAR_COUNTER`, `0x0004`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_counters(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::CLEAR_COUNTER,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Clears only spectrum channel counts (`CLEAR_DATA`, `0x0005`, `0..32768`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_data(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::CLEAR_DATA,
            0,
            MAX_TOTAL_PHA_CHANNELS_U32,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries gross integral counts across `start..start + count` (`SHOW_INTEGRAL`, `0x0079`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn integral(&self, start: u32, count: u32) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_args2(
            &mut inner.transport,
            opcodes::SHOW_INTEGRAL,
            start,
            count,
            retry,
        )
        .await
    }

    /// Queries whether acquisition is currently running (`SHOW_ACTIVE`, `0x005D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn is_running(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_ACTIVE, retry).await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries elapsed live time (`SHOW_LIVE`, `0x007D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn live_time(&self) -> Result<Duration> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks = protocol::query_u32(&mut inner.transport, opcodes::SHOW_LIVE, retry).await?;
        drop(inner);
        Ok(protocol::ticks_to_duration(ticks))
    }

    /// Queries the current hardware operating mode (`SHOW_MODE`, `0x0083`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn mode(&self) -> Result<AcquisitionMode> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let mode = protocol::query_operating_mode(&mut inner.transport, retry).await?;
        inner.mode = mode;
        drop(inner);
        Ok(mode)
    }

    /// Queries peak channel count across `start..start + count` (`SHOW_PEAK`, `0x0086`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn peak(&self, start: u32, count: u32) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_args2(
            &mut inner.transport,
            opcodes::SHOW_PEAK,
            start,
            count,
            retry,
        )
        .await
    }

    /// Queries the channel index containing the peak across `start..start + count` (`SHOW_PEAK_CHANNEL`, `0x0087`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn peak_channel(&self, start: u32, count: u32) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32_with_args2(
            &mut inner.transport,
            opcodes::SHOW_PEAK_CHANNEL,
            start,
            count,
            retry,
        )
        .await
    }

    /// Reads the full PHA spectrum (`0..conversion_gain`) from the active view with live/real timers.
    ///
    /// Equivalent to [`Self::read_spectrum`].
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn read_full_spectrum(&self) -> Result<Spectrum> {
        self.read_spectrum().await
    }

    /// Reads the full active-view PHA spectrum (`0..conversion_gain`) along with live/real timers.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn read_spectrum(&self) -> Result<Spectrum> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let view = inner.active_view;
        let conv_gain = inner.ensure_conversion_gain(retry).await? as usize;
        let [live_ticks, true_ticks, _, _] =
            protocol::query_u32x4(&mut inner.transport, opcodes::SHOW_STATUS, retry).await?;
        let mut spectrum =
            data::read_full_pha_spectrum(&mut inner.transport, view, conv_gain).await?;
        drop(inner);
        spectrum.live_time = Some(protocol::ticks_to_duration(live_ticks));
        spectrum.real_time = Some(protocol::ticks_to_duration(true_ticks));
        Ok(spectrum)
    }

    /// Reads a partial channel slice (`start_channel..start_channel + num_channels`) from `view`.
    ///
    /// Note that unlike [`Self::read_spectrum`], [`Self::read_spectrum_view`], and
    /// [`Self::read_full_spectrum`], this slice helper does not query `SHOW_STATUS` (`0x0093`),
    /// so [`Spectrum::live_time`] and [`Spectrum::real_time`] remain `None`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
    pub async fn read_spectrum_range(
        &self,
        view: PhaView,
        start_channel: u16,
        num_channels: usize,
    ) -> Result<Spectrum> {
        let mut inner = self.client.inner.lock().await;
        data::read_pha_spectrum(&mut inner.transport, view, start_channel, num_channels).await
    }

    /// Reads the full PHA spectrum (`0..conversion_gain`) from an explicit [`PhaView`] along
    /// with live/real timers.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] if [`PhaView::View1`] is requested on a non-`Detective-X`
    /// variant, or transport/protocol/device errors.
    pub async fn read_spectrum_view(&self, view: PhaView) -> Result<Spectrum> {
        let _ = view.channel_offset_for(self.client.variant())?;
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let conv_gain = inner.ensure_conversion_gain(retry).await? as usize;
        let [live_ticks, true_ticks, _, _] =
            protocol::query_u32x4(&mut inner.transport, opcodes::SHOW_STATUS, retry).await?;
        let mut spectrum =
            data::read_full_pha_spectrum(&mut inner.transport, view, conv_gain).await?;
        drop(inner);
        spectrum.live_time = Some(protocol::ticks_to_duration(live_ticks));
        spectrum.real_time = Some(protocol::ticks_to_duration(true_ticks));
        Ok(spectrum)
    }

    /// Queries elapsed real (true) time (`SHOW_TRUE`, `0x009A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn real_time(&self) -> Result<Duration> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ticks = protocol::query_u32(&mut inner.transport, opcodes::SHOW_TRUE, retry).await?;
        drop(inner);
        Ok(protocol::ticks_to_duration(ticks))
    }

    /// Writes raw 32-bit channel words (including bit-31 ROI flags) into the active view starting
    /// at `start_channel` via `SET_DATA` (`0x014E`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if the range exceeds `16,384` channels, or
    /// transport/protocol/device errors.
    pub async fn set_data(&self, start_channel: u16, words: &[u32]) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.active_view;
        data::set_data_words(&mut inner.transport, view, start_channel, words).await
    }

    /// Writes raw 32-bit channel words into an explicit [`PhaView`] starting at `start_channel`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/device errors.
    pub async fn set_data_view(
        &self,
        view: PhaView,
        start_channel: u16,
        words: &[u32],
    ) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::set_data_words(&mut inner.transport, view, start_channel, words).await
    }

    /// Switches the instrument operating mode (`Pha`, `Sample`, or `List`).
    ///
    /// Protocol sequence:
    /// - `Pha`: issues `CLEAR_ALL` (`0x0003`) then `SET_MODE_PHA` (`0x0042`).
    /// - `Sample`: issues `CLEAR_ALL` (`0x0003`) then `SET_MODE_SAMPLE` (`0x0044`).
    /// - `List`: rejects original `Detective` (`PID 0x0010`) with [`DetectiveXError::UnsupportedFeature`];
    ///   issues `SET_MODE_LIST` (`0x01A8`) without `CLEAR_ALL`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] for List Mode on original `Detective`, or
    /// transport/protocol/device errors.
    pub async fn set_mode(&self, mode: AcquisitionMode) -> Result<()> {
        let variant = self.client.variant();
        if mode == AcquisitionMode::List && !variant.uses_high_speed_get_data() {
            return Err(DetectiveXError::UnsupportedFeature {
                model: variant.model_name(),
                feature: "List Mode",
            });
        }

        let mut inner = self.client.inner.lock().await;
        match mode {
            AcquisitionMode::Pha => {
                protocol::usb_cmd(
                    &mut inner.transport,
                    opcodes::CLEAR_ALL,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                protocol::usb_cmd(
                    &mut inner.transport,
                    opcodes::SET_MODE_PHA,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            AcquisitionMode::Sample => {
                protocol::usb_cmd(
                    &mut inner.transport,
                    opcodes::CLEAR_ALL,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
                protocol::usb_cmd(
                    &mut inner.transport,
                    opcodes::SET_MODE_SAMPLE,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            AcquisitionMode::List => {
                protocol::usb_cmd(
                    &mut inner.transport,
                    opcodes::SET_MODE_LIST,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
        }
        inner.mode = mode;
        drop(inner);
        Ok(())
    }

    /// Selects the active default [`PhaView`] (`View1` is supported only on `Detective-X` `PID 0x003F`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] if [`PhaView::View1`] is selected on a legacy variant.
    pub async fn set_view(&self, view: PhaView) -> Result<()> {
        let _ = view.channel_offset_for(self.client.variant())?;
        self.client.inner.lock().await.active_view = view;
        Ok(())
    }

    /// Starts spectrum/list acquisition (`START`, `0x00A5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn start(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::START,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries a live [`AcquisitionStatus`] snapshot (`SHOW_STATUS` `0x0093` + `SHOW_MODE` `0x0083`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<AcquisitionStatus> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let [live_ticks, true_ticks, active_flag, _hv_stat] =
            protocol::query_u32x4(&mut inner.transport, opcodes::SHOW_STATUS, retry).await?;
        let mode = protocol::query_operating_mode(&mut inner.transport, retry).await?;
        inner.mode = mode;
        drop(inner);

        let dead_time_pct = (true_ticks > 0).then(|| {
            let live_f = f64::from(live_ticks);
            let true_f = f64::from(true_ticks);
            ((true_f - live_f) / true_f * 100.0_f64).clamp(0.0_f64, 100.0_f64)
        });

        Ok(AcquisitionStatus {
            running: active_flag != 0,
            live_time: protocol::ticks_to_duration(live_ticks),
            real_time: protocol::ticks_to_duration(true_ticks),
            mode,
            dead_time_pct,
        })
    }

    /// Stops spectrum/list acquisition (`STOP`, `0x00A9`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn stop(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::STOP,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Returns the currently selected default [`PhaView`] (`View0` or `View1`).
    pub async fn view(&self) -> PhaView {
        self.client.inner.lock().await.active_view
    }
}

// ============================================================================
// 11. ListModeControl & UsbListStream
// ============================================================================

/// Async pull-based List Mode FIFO stream borrowing [`DetectiveXUsb`].
///
/// Acquires the parent client's mutex **only for the duration of each individual batch transfer**,
/// allowing other tasks to query telemetry or stop acquisition concurrently without deadlocking.
pub struct UsbListStream<'client, T: UsbTransport = Box<dyn UsbTransport>> {
    chunk_bytes: usize,
    client: &'client DetectiveXUsb<T>,
    total_bytes: u64,
    total_events: u64,
}

impl<T: UsbTransport> fmt::Debug for UsbListStream<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsbListStream")
            .field("variant", &self.client.variant())
            .field("chunk_bytes", &self.chunk_bytes)
            .field("total_events", &self.total_events)
            .field("total_bytes", &self.total_bytes)
            .finish()
    }
}

impl<'client, T: UsbTransport> UsbListStream<'client, T> {
    /// Returns the requested per-batch chunk size in bytes.
    #[must_use]
    pub const fn chunk_bytes(&self) -> usize {
        self.chunk_bytes
    }

    pub(crate) const fn new(client: &'client DetectiveXUsb<T>, chunk_bytes: usize) -> Self {
        Self {
            chunk_bytes,
            client,
            total_bytes: 0,
            total_events: 0,
        }
    }

    /// Reads the next non-empty [`ListBatch`] from the instrument's List Mode FIFO.
    ///
    /// Acquires the device mutex solely for this transfer and releases it immediately afterward.
    /// Returns `Ok(None)` when the instrument FIFO currently holds zero words.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] on original `Detective` (`PID 0x0010`),
    /// [`DetectiveXError::InvalidParameter`] if `chunk_bytes` is in `1..4`, or transport/protocol errors.
    pub async fn next_batch(&mut self) -> Result<Option<ListBatch>> {
        let batch = {
            let mut inner = self.client.inner.lock().await;
            data::read_list_batch(&mut inner.transport, self.chunk_bytes).await?
        };
        if batch.is_empty() {
            return Ok(None);
        }
        let event_count = u64::try_from(batch.events.len()).unwrap_or(u64::MAX);
        let bytes_read = u64::try_from(batch.bytes_read).unwrap_or(u64::MAX);
        self.total_events = self.total_events.saturating_add(event_count);
        self.total_bytes = self.total_bytes.saturating_add(bytes_read);
        Ok(Some(batch))
    }

    /// Resets the cumulative event and byte counters to zero.
    pub const fn reset_counters(&mut self) {
        self.total_events = 0;
        self.total_bytes = 0;
    }

    /// Returns the cumulative raw FIFO bytes drained by this stream.
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Returns the cumulative number of [`crate::ListEvent`]s drained by this stream.
    #[must_use]
    pub const fn total_events(&self) -> u64 {
        self.total_events
    }
}

impl<'client, T: UsbTransport> ListModeControl<'client, T> {
    /// Clears the instrument's List Mode FIFO buffer (`CLEAR_LIST`, `0x01AB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x2(
            &mut inner.transport,
            opcodes::CLEAR_LIST,
            0,
            MAX_TOTAL_PHA_CHANNELS_U32,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries whether a List Mode counter is enabled (`index` in `0..=1`, `SHOW_COUNTER_LIST`, `0x01AE`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `index > 1`, or transport/protocol/device errors.
    pub async fn counter_enabled(&self, index: u32) -> Result<bool> {
        if index > 1 {
            return Err(DetectiveXError::invalid_parameter(
                "list_counter_index",
                format!("must be in 0..=1, got {index}"),
            ));
        }
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32_with_arg(
            &mut inner.transport,
            opcodes::SHOW_COUNTER_LIST,
            index,
            retry,
        )
        .await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the List Mode deadtime extension (`SHOW_DEADTIME_EXTENSION`, `0x01B1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn deadtime_extension(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_DEADTIME_EXTENSION,
            retry,
        )
        .await
    }

    /// Queries the List Mode preset (`SHOW_PRESETS_LIST`, `0x01AA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn preset(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_PRESETS_LIST, retry).await
    }

    /// Reads a single batch of List Mode FIFO events (`<= max_bytes`, clamped per variant).
    ///
    /// Rejects original `Detective` (`PID 0x0010`) with [`DetectiveXError::UnsupportedFeature`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
    pub async fn read_batch(&self, max_bytes: usize) -> Result<ListBatch> {
        let mut inner = self.client.inner.lock().await;
        data::read_list_batch(&mut inner.transport, max_bytes).await
    }

    /// Enables or disables a List Mode counter (`index` in `0..=1`, `0x01AC` / `0x01AD`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `index > 1`, or transport/protocol/device errors.
    pub async fn set_counter_enabled(&self, index: u32, enabled: bool) -> Result<()> {
        if index > 1 {
            return Err(DetectiveXError::invalid_parameter(
                "list_counter_index",
                format!("must be in 0..=1, got {index}"),
            ));
        }
        let cmd = if enabled {
            opcodes::ENABLE_COUNTER_LIST
        } else {
            opcodes::DISABLE_COUNTER_LIST
        };
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(&mut inner.transport, cmd, index, RetryPolicy::NonIdempotent).await
    }

    /// Sets the List Mode deadtime extension (`SET_DEADTIME_EXTENSION`, `0x01B0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_deadtime_extension(&self, value: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_DEADTIME_EXTENSION,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the List Mode preset (`SET_PRESETS_LIST`, `0x01A9`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_preset(&self, value: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_PRESETS_LIST,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Creates an async pull-based [`UsbListStream`] that locks the device mutex per batch.
    #[must_use]
    pub const fn stream(&self, chunk_bytes: usize) -> UsbListStream<'client, T> {
        UsbListStream::new(self.client, chunk_bytes)
    }
}

// ============================================================================
// 12. InsightControl
// ============================================================================

impl<T: UsbTransport> InsightControl<'_, T> {
    /// Queries whether automatic sample thresholding is enabled (`SHOW_THRESHOLD_AUTOMATIC`, `0x0094`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn auto_threshold(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_THRESHOLD_AUTOMATIC,
            retry,
        )
        .await?;
        drop(inner);
        Ok(raw != 0)
    }

    /// Queries the Sample / `InSight` trigger delay (`SHOW_DELAY_SAMPLE`, `0x006C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn delay(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_DELAY_SAMPLE, retry).await
    }

    /// Queries the Sample / `InSight` capture length (`SHOW_LENGTH_SAMPLE`, `0x007C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn length(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_LENGTH_SAMPLE, retry).await
    }

    /// Queries the negative sample threshold (`SHOW_THRESHOLD_NEGATIVE`, `0x0095`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn negative_threshold(&self) -> Result<i32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_i32(
            &mut inner.transport,
            opcodes::SHOW_THRESHOLD_NEGATIVE,
            retry,
        )
        .await
    }

    /// Queries the positive sample threshold (`SHOW_THRESHOLD_POSITIVE`, `0x0096`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn positive_threshold(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(
            &mut inner.transport,
            opcodes::SHOW_THRESHOLD_POSITIVE,
            retry,
        )
        .await
    }

    /// Reads an `InSight` oscilloscope waveform of `sample_count` samples (`<= 8192`) starting at `0`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `sample_count > 8192`, or transport/protocol errors.
    pub async fn read_waveform(&self, sample_count: usize) -> Result<InsightWaveform> {
        let mut inner = self.client.inner.lock().await;
        data::read_insight_waveform(&mut inner.transport, 0, sample_count).await
    }

    /// Reads an `InSight` oscilloscope waveform starting at `start_sample` (`sample_count <= 8192`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `sample_count > 8192`, or transport/protocol errors.
    pub async fn read_waveform_from(
        &self,
        start_sample: u32,
        sample_count: usize,
    ) -> Result<InsightWaveform> {
        let mut inner = self.client.inner.lock().await;
        data::read_insight_waveform(&mut inner.transport, start_sample, sample_count).await
    }

    /// Queries the Sample / `InSight` ROI selector (`SHOW_ROI_SAMPLE`, `0x008D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn roi(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_ROI_SAMPLE, retry).await
    }

    /// Enables or disables automatic sample thresholding (`0x001B` / `0x0011`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_auto_threshold(&self, enabled: bool) -> Result<()> {
        let cmd = if enabled {
            opcodes::ENABLE_THRESHOLD_AUTOMATIC
        } else {
            opcodes::DISABLE_THRESHOLD_AUTOMATIC
        };
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Sets the Sample / `InSight` trigger delay (`0..=65535`, `SET_DELAY_SAMPLE`, `0x0031`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `delay > 65535`, or transport/protocol/device errors.
    pub async fn set_delay(&self, delay: u32) -> Result<()> {
        if delay > 0xFFFF {
            return Err(DetectiveXError::invalid_parameter(
                "sample_delay",
                format!("must be in 0..=65535, got {delay}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_DELAY_SAMPLE,
            delay,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the Sample / `InSight` capture length (`256..=4096`, `SET_LENGTH_SAMPLE`, `0x003D`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `length` is outside `256..=4096`, or
    /// transport/protocol/device errors.
    pub async fn set_length(&self, length: u32) -> Result<()> {
        if !(256..=4_096).contains(&length) {
            return Err(DetectiveXError::invalid_parameter(
                "sample_length",
                format!("must be in 256..=4096, got {length}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_LENGTH_SAMPLE,
            length,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the negative sample threshold (`-8_388_604..=0`, `SET_THRESHOLD_NEGATIVE`, `0x0050`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `threshold` is outside `-8_388_604..=0`, or
    /// transport/device errors.
    pub async fn set_negative_threshold(&self, threshold: i32) -> Result<()> {
        if !(-0x007F_FFFC_i32..=0_i32).contains(&threshold) {
            return Err(DetectiveXError::invalid_parameter(
                "negative_threshold",
                format!("must be in -8388604..=0, got {threshold}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_i32(
            &mut inner.transport,
            opcodes::SET_THRESHOLD_NEGATIVE,
            threshold,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the positive sample threshold (`0..=16_777_215`, `SET_THRESHOLD_POSITIVE`, `0x0051`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `threshold > 16_777_215`, or transport/device errors.
    pub async fn set_positive_threshold(&self, threshold: u32) -> Result<()> {
        if threshold > 0x00FF_FFFF {
            return Err(DetectiveXError::invalid_parameter(
                "positive_threshold",
                format!("must be in 0..=16777215, got {threshold}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_THRESHOLD_POSITIVE,
            threshold,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the Sample / `InSight` ROI selector (`0..=512`, `SET_ROI_SAMPLE`, `0x0049`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `roi > 512`, or transport/protocol/device errors.
    pub async fn set_roi(&self, roi: u32) -> Result<()> {
        if roi > 512 {
            return Err(DetectiveXError::invalid_parameter(
                "sample_roi",
                format!("must be in 0..=512, got {roi}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_ROI_SAMPLE,
            roi,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the signed 24-bit sample trigger threshold (`-8388608..=8388607`, `SET_THRESHOLD_SAMPLE`, `0x0052`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if out of 24-bit signed range, or transport/device errors.
    pub async fn set_threshold(&self, raw: i32) -> Result<()> {
        let validated = protocol::validate_sample_threshold_raw(raw)?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_i32(
            &mut inner.transport,
            opcodes::SET_THRESHOLD_SAMPLE,
            validated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the Sample / `InSight` trigger mode (`SET_TRIGGER_SAMPLE`, `0x0055`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn set_trigger_mode(&self, mode: SampleTriggerMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(
            &mut inner.transport,
            opcodes::SET_TRIGGER_SAMPLE,
            mode.to_wire(),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries sample threshold status `(auto_enabled, raw_threshold)` (`SHOW_THRESHOLD_SAMPLE`, `0x0097`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn threshold(&self) -> Result<(bool, i32)> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let (auto_raw, val) =
            protocol::query_u32x2(&mut inner.transport, opcodes::SHOW_THRESHOLD_SAMPLE, retry)
                .await?;
        drop(inner);
        Ok((auto_raw != 0, i32::from_le_bytes(val.to_le_bytes())))
    }

    /// Queries the Sample / `InSight` trigger mode (`SHOW_TRIGGER_SAMPLE`, `0x00BA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn trigger_mode(&self) -> Result<SampleTriggerMode> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw =
            protocol::query_u32(&mut inner.transport, opcodes::SHOW_TRIGGER_SAMPLE, retry).await?;
        drop(inner);
        SampleTriggerMode::from_wire(raw)
    }

    /// Triggers a single Sample / `InSight` waveform capture (`SAMPLE`, `0x0026`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn trigger_sample(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(
            &mut inner.transport,
            opcodes::SAMPLE,
            RetryPolicy::NonIdempotent,
        )
        .await
    }
}

// ============================================================================
// 13. RoiControl
// ============================================================================

impl<T: UsbTransport> RoiControl<'_, T> {
    /// Clears hardware ROI flags across `start..start + count` (`CLEAR_ROI`, `0x0007`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `count == 0` or the range exceeds `32,768`,
    /// or transport/protocol/device errors.
    pub async fn clear(&self, start: u32, count: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::clear_roi(&mut inner.transport, start, count).await
    }

    /// Clears all hardware ROI flags across all 32,768 PHA channels (`CLEAR_ROI 0 32768`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::clear_roi(&mut inner.transport, 0, MAX_TOTAL_PHA_CHANNELS_U32).await
    }

    /// Reads the complete per-channel [`RoiMask`] (`0..channel_count`) from the active PHA view.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `channel_count > 16384`, or transport/protocol errors.
    pub async fn read_mask(&self, channel_count: usize) -> Result<RoiMask> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.active_view;
        data::read_roi_mask(&mut inner.transport, view, channel_count).await
    }

    /// Reads the complete per-channel [`RoiMask`] (`0..channel_count`) from an explicit [`PhaView`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
    pub async fn read_mask_view(&self, view: PhaView, channel_count: usize) -> Result<RoiMask> {
        let mut inner = self.client.inner.lock().await;
        data::read_roi_mask(&mut inner.transport, view, channel_count).await
    }

    /// Marks hardware ROI flags across `start..start + count` (`SET_ROI`, `0x0048`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `count == 0` or the range exceeds `32,768`,
    /// or transport/protocol/device errors.
    pub async fn set(&self, start: u32, count: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::set_roi(&mut inner.transport, start, count).await
    }

    /// Queries the current hardware ROI `(start, width)` (`SHOW_ROI`, `0x008C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn show(&self) -> Result<(u32, u32)> {
        let mut inner = self.client.inner.lock().await;
        data::show_roi(&mut inner.transport).await
    }

    /// Queries the next hardware ROI `(start, width)` (`SHOW_NEXT`, `0x0085`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn show_next(&self) -> Result<(u32, u32)> {
        let mut inner = self.client.inner.lock().await;
        data::show_next_roi(&mut inner.transport).await
    }
}

// ============================================================================
// 14. SystemControl
// ============================================================================

impl<T: UsbTransport> SystemControl<'_, T> {
    /// Queries key/value application data stored on the instrument (`SHOW_DATA_APPLICATION`, `0x0067`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `key` contains a NUL byte, or transport/device errors.
    pub async fn app_data(&self, key: &str) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_cstr(
            &mut inner.transport,
            opcodes::SHOW_DATA_APPLICATION,
            key,
            0xB4,
            retry,
        )
        .await
    }

    /// Queries the instrument real-time clock (`SHOW_DATE` `0x0068` as `(day, month, year_2digit)`
    /// + `SHOW_TIME` `0x0098` as `(hour, minute, second)`).
    ///
    /// Reconstructs 2-digit wire years (`0..=99`) as 4-digit years (`2000 + y`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn clock(&self) -> Result<InstrumentClock> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let [day_raw, month_raw, year_raw] =
            protocol::query_u32x3(&mut inner.transport, opcodes::SHOW_DATE, retry).await?;
        let [hour, minute, second] =
            protocol::query_u32x3(&mut inner.transport, opcodes::SHOW_TIME, retry).await?;
        drop(inner);
        let day = day_raw & 0xFF;
        let month = month_raw & 0xFF;
        let y2 = year_raw & 0xFF;
        let year = if y2 < 100 {
            2000_u32.saturating_add(y2)
        } else {
            y2
        };
        Ok(InstrumentClock {
            day,
            hour,
            minute,
            month,
            second,
            year,
        })
    }

    /// Queries the instrument configuration record string for `index` (`SHOW_CONFIGURATION`, `0x0061`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn configuration(&self, index: u32) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string_with_arg(
            &mut inner.transport,
            opcodes::SHOW_CONFIGURATION,
            index,
            0x80,
            retry,
        )
        .await
    }

    /// Queries live identification metadata (`DeviceInfo`) from the connected instrument.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        let retry = self.client.idempotent_retry();
        let variant = self.client.variant();
        let mut inner = self.client.inner.lock().await;

        let firmware_version =
            match protocol::query_string(&mut inner.transport, opcodes::SHOW_VERSION, 0x80, retry)
                .await
            {
                Ok(ver) if !ver.is_empty() => {
                    inner.firmware_version = Some(ver.clone());
                    Some(ver)
                }
                Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => {
                    inner.firmware_version.clone()
                }
                Err(err) => return Err(err),
            };

        let serial =
            match protocol::query_string(&mut inner.transport, opcodes::SHOW_SNUM, 0x80, retry)
                .await
            {
                Ok(serial_str) if !serial_str.is_empty() => {
                    inner.serial_number = Some(serial_str.clone());
                    Some(serial_str)
                }
                Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => inner
                    .serial_number
                    .clone()
                    .or_else(|| inner.transport.serial_number().map(ToOwned::to_owned)),
                Err(err) => return Err(err),
            };
        drop(inner);

        Ok(DeviceInfo {
            model: variant.model_name().to_owned(),
            serial,
            firmware_version,
            endpoint: Some(format!(
                "usb:{:04X}:{:04X}",
                crate::transport::VID_ORTEC,
                variant.pid()
            )),
        })
    }

    /// Queries the 128-bit `SHOW_FEATURES` capability mask (`0x039E`), applying the
    /// initialization fallback mask and `MIOFEAT_PINGPONG` augmentation when needed.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn features_mask(&self) -> Result<[u32; 4]> {
        let retry = self.client.idempotent_retry();
        let variant = self.client.variant();
        let mut inner = self.client.inner.lock().await;
        let mask = inner.query_features_with_fallback(variant, retry).await?;
        inner.feature_mask = mask;
        drop(inner);
        Ok(mask)
    }

    /// Queries whether MCA mode (`bInMCAMode`) is active (`SHOW_MODE_MCA`, `0x018D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn in_mca_mode(&self) -> Result<bool> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let raw = protocol::query_u32(&mut inner.transport, opcodes::SHOW_MODE_MCA, retry).await?;
        let active = raw != 0;
        inner.in_mca_mode = active;
        drop(inner);
        Ok(active)
    }

    /// Queries the FPGA / logic version string (`SHOW_VERSION_LOGIC`, `0x009F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn logic_version(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_string(
            &mut inner.transport,
            opcodes::SHOW_VERSION_LOGIC,
            0x80,
            retry,
        )
        .await
    }

    /// Sends a raw 0-argument binary USB command opcode directly to the spectrometer.
    ///
    /// # Warning
    /// This is a low-level protocol escape hatch that bypasses all parameter validation,
    /// variant guards, and cached-state synchronization. Sending undocumented or destructive
    /// opcodes can alter HV bias, stop/clear acquisition, or leave internal driver caches
    /// out of sync with hardware state. Always prefer typed domain handle methods where available.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn raw_cmd(&self, cmd: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::usb_cmd(&mut inner.transport, cmd, RetryPolicy::NonIdempotent).await
    }

    /// Executes a raw Full-Speed Bulk command dialog directly over the underlying [`UsbTransport`].
    ///
    /// # Warning
    /// This is the lowest-level command-pipe escape hatch. Callers are responsible for building
    /// valid `[cmd_le16, rx_len_le16, payload...]` wire frames, interpreting `[errMac, errMic, ...]`
    /// replies, and supplying [`RetryPolicy::NonIdempotent`] for any mutating or FIFO-consuming
    /// command.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn raw_fs_exchange(
        &self,
        tx: &[u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
    ) -> Result<Vec<u8>> {
        let mut inner = self.client.inner.lock().await;
        protocol::fs_dialog_with_retry(&mut inner.transport, tx, expected_rx_len, retry).await
    }

    /// Sends a raw binary USB query opcode returning a big-endian `u32` directly to the spectrometer.
    ///
    /// # Warning
    /// This is a low-level protocol escape hatch that bypasses variant checks and typed decoding.
    /// Passing a mutating opcode to `raw_query_u32` could retry a non-idempotent command under
    /// [`RetryPolicy::Idempotent`] and desynchronize cached client metadata.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn raw_query_u32(&self, cmd: u16) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, cmd, retry).await
    }

    /// Sends a raw binary USB command opcode with a big-endian `u32` argument directly to
    /// the spectrometer.
    ///
    /// # Warning
    /// This is a low-level protocol escape hatch that bypasses all hardware range/step validation,
    /// safety limits (such as HV bounds or shaping ranges), and cached metadata updates.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn raw_set_u32(&self, cmd: u16, value: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32(&mut inner.transport, cmd, value, RetryPolicy::NonIdempotent).await
    }

    /// Queries the instrument serial number (`SHOW_SNUM`, `0x0092`), falling back to the cached
    /// or USB descriptor serial if the device returns an empty string or rejects `SHOW_SNUM`.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn serial(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        match protocol::query_string(&mut inner.transport, opcodes::SHOW_SNUM, 0x80, retry).await {
            Ok(queried) if !queried.is_empty() => {
                inner.serial_number = Some(queried.clone());
                Ok(queried)
            }
            Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => Ok(inner
                .serial_number
                .clone()
                .or_else(|| inner.transport.serial_number().map(ToOwned::to_owned))
                .unwrap_or_default()),
            Err(err) => Err(err),
        }
    }

    /// Stores a key/value application data string on the instrument (`SET_DATA_APPLICATION`, `0x002C`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `key` or `value` contains a NUL byte, or
    /// transport/protocol/device errors.
    pub async fn set_app_data(&self, key: &str, value: &str) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        protocol::set_cstr2(
            &mut inner.transport,
            opcodes::SET_DATA_APPLICATION,
            key,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the instrument real-time clock (`SET_DATE` `0x002D` as `(day, month, year_2digit)`
    /// + `SET_TIME` `0x0053` as `(hour, minute, second)`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if any calendar/clock field is out of range, or
    /// transport/protocol/device errors.
    pub async fn set_clock(&self, clock: InstrumentClock) -> Result<()> {
        clock.validate()?;
        let year_2digit = clock.year_2digit()?;
        let mut inner = self.client.inner.lock().await;
        protocol::set_u32x3(
            &mut inner.transport,
            opcodes::SET_DATE,
            clock.day,
            clock.month,
            year_2digit,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        protocol::set_u32x3(
            &mut inner.transport,
            opcodes::SET_TIME,
            clock.hour,
            clock.minute,
            clock.second,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Queries the number of on-board stored spectra (`SHOW_SPECTRUM_COUNT`, `0x00DC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn stored_spectrum_count(&self) -> Result<u32> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        protocol::query_u32(&mut inner.transport, opcodes::SHOW_SPECTRUM_COUNT, retry).await
    }

    /// Queries the firmware version string (`SHOW_VERSION`, `0x009E`) and updates the cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn version(&self) -> Result<String> {
        let retry = self.client.idempotent_retry();
        let mut inner = self.client.inner.lock().await;
        let ver = protocol::query_string(&mut inner.transport, opcodes::SHOW_VERSION, 0x80, retry)
            .await?;
        inner.firmware_version = Some(ver.clone());
        drop(inner);
        Ok(ver)
    }
}

/// Parses a `"lat,lon"` GPS ASCII string into a validated WGS-84 [`GpsFix`].
fn parse_usb_gps_fix(raw: &str) -> Option<GpsFix> {
    let mut parts = raw.trim().split(',');
    let lat: f64 = parts.next()?.trim().parse().ok()?;
    let lon: f64 = parts.next()?.trim().parse().ok()?;
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    if !(-90.0_f64..=90.0_f64).contains(&lat) || !(-180.0_f64..=180.0_f64).contains(&lon) {
        return None;
    }
    if lat == 0.0_f64 && lon == 0.0_f64 {
        return None;
    }
    Some(GpsFix {
        latitude: lat,
        longitude: lon,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{DetectiveUsbVariant, MockUsbTransport, UsbExchangeKind};
    use crate::types::ROI_BIT;

    #[tokio::test]
    async fn acquisition_views_fs_fallback_set_data_and_rois_work() {
        // Detective-X: View 0 and View 1 (+0x4000)
        let mut dx_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx_mock.set_timers_ticks(250, 300); // 5.0 s live, 6.0 s real
        let mut v0 = vec![0_u32; 0x4000];
        if let Some(slot) = v0.get_mut(10) {
            *slot = 0x2A | ROI_BIT;
        }
        if let Some(slot) = v0.get_mut(11) {
            *slot = 0x64 | ROI_BIT;
        }
        dx_mock.set_pha_view0(&v0);
        let mut v1 = vec![0_u32; 0x4000];
        if let Some(slot) = v1.get_mut(10) {
            *slot = 999;
        }
        dx_mock.set_pha_view1(&v1);

        let dx = DetectiveXUsb::connect_transport(dx_mock).await.unwrap();
        let st = dx.acquisition().status().await.unwrap();
        assert!(!st.running);
        assert_eq!(st.live_time, Duration::from_secs(5));
        assert_eq!(st.real_time, Duration::from_secs(6));
        assert!((st.dead_time_pct.unwrap() - (100.0 / 6.0)).abs() < 1e-6_f64);

        let sp0 = dx.acquisition().read_spectrum().await.unwrap();
        assert_eq!(sp0.len(), 0x4000);
        assert_eq!(sp0.counts.get(10).copied(), Some(42));
        assert_eq!(sp0.roi_flags.get(10).copied(), Some(true));
        assert_eq!(sp0.live_time, Some(Duration::from_secs(5)));
        assert_eq!(sp0.real_time, Some(Duration::from_secs(6)));

        let sp1 = dx
            .acquisition()
            .read_spectrum_view(PhaView::View1)
            .await
            .unwrap();
        assert_eq!(sp1.counts.get(10).copied(), Some(999));

        dx.acquisition().set_view(PhaView::View1).await.unwrap();
        assert_eq!(dx.acquisition().view().await, PhaView::View1);
        dx.acquisition().set_data(5, &[77, 88]).await.unwrap();
        let sp1_after = dx.acquisition().read_full_spectrum().await.unwrap();
        assert_eq!(sp1_after.counts.get(5).copied(), Some(77));
        assert_eq!(sp1_after.counts.get(6).copied(), Some(88));

        // ROI control on View 0
        dx.acquisition().set_view(PhaView::View0).await.unwrap();
        dx.rois().clear_all().await.unwrap();
        dx.rois().set(100, 5).await.unwrap();
        assert_eq!(dx.rois().show().await.unwrap(), (100, 5));
        assert_eq!(dx.rois().show_next().await.unwrap(), (100, 5));
        let mask = dx.rois().read_mask(256).await.unwrap();
        assert_eq!(mask.count_marked(), 5);
        assert!(mask.is_roi(100));
        assert!(mask.is_roi(104));
        assert!(!mask.is_roi(105));
        dx.rois().clear(102, 2).await.unwrap();
        let mask2 = dx.rois().read_mask(256).await.unwrap();
        assert_eq!(mask2.count_marked(), 3);

        // Start / Stop / Clear lifecycle
        dx.acquisition().start().await.unwrap();
        assert!(dx.acquisition().is_running().await.unwrap());
        dx.acquisition().stop().await.unwrap();
        assert!(!dx.acquisition().is_running().await.unwrap());
        dx.acquisition().clear_counters().await.unwrap();
        assert_eq!(dx.acquisition().live_time().await.unwrap(), Duration::ZERO);
        assert_eq!(dx.acquisition().real_time().await.unwrap(), Duration::ZERO);

        // Legacy Detective (PID 0x0010): View 1 rejected, FS QueryData(0xBB) fallback works!
        let mut det_mock = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        det_mock.set_pha_view0(&[1, 2, 3, 4 | ROI_BIT]);
        let det = DetectiveXUsb::connect_transport(det_mock).await.unwrap();
        assert!(matches!(
            det.acquisition().set_view(PhaView::View1).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));
        assert!(matches!(
            det.acquisition().read_spectrum_view(PhaView::View1).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));
        let det_sp = det.acquisition().read_spectrum().await.unwrap();
        assert_eq!(det_sp.len(), 8_192);
        assert_eq!(det_sp.counts.get(..4), Some([1, 2, 3, 4].as_slice()));
        assert_eq!(det_sp.roi_flags.get(3).copied(), Some(true));
    }

    #[test]
    fn all_14_handles_implement_copy_clone_debug() {
        assert_handle_traits::<HvControl<'_, MockUsbTransport>>();
        assert_handle_traits::<AmpControl<'_, MockUsbTransport>>();
        assert_handle_traits::<ShapingControl<'_, MockUsbTransport>>();
        assert_handle_traits::<GateControl<'_, MockUsbTransport>>();
        assert_handle_traits::<PresetControl<'_, MockUsbTransport>>();
        assert_handle_traits::<StabilizerControl<'_, MockUsbTransport>>();
        assert_handle_traits::<CoolerControl<'_, MockUsbTransport>>();
        assert_handle_traits::<NuclideControl<'_, MockUsbTransport>>();
        assert_handle_traits::<AudioControl<'_, MockUsbTransport>>();
        assert_handle_traits::<AcquisitionControl<'_, MockUsbTransport>>();
        assert_handle_traits::<ListModeControl<'_, MockUsbTransport>>();
        assert_handle_traits::<InsightControl<'_, MockUsbTransport>>();
        assert_handle_traits::<RoiControl<'_, MockUsbTransport>>();
        assert_handle_traits::<SystemControl<'_, MockUsbTransport>>();

        // Boxed default type parameter also satisfies Copy + Clone + Debug.
        assert_handle_traits::<HvControl<'_>>();
        assert_handle_traits::<SystemControl<'_>>();
    }

    fn assert_handle_traits<H: Copy + Clone + fmt::Debug>() {}

    #[tokio::test]
    async fn amp_controls_enforce_bounds_and_round_trip() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        let fg = client.amp().set_fine_gain(0.75).await.unwrap();
        assert!(!fg.is_rounded());
        assert!((client.amp().fine_gain().await.unwrap() - 0.75).abs() < 1e-6_f64);
        drop(client.amp().set_fine_gain(0.1).await.unwrap_err());

        client.amp().set_coarse_gain(8).await.unwrap();
        assert_eq!(client.amp().coarse_gain().await.unwrap(), 8);
        drop(client.amp().set_coarse_gain(3).await.unwrap_err());

        client.amp().set_fast_gain(3).await.unwrap();
        assert_eq!(client.amp().fast_gain().await.unwrap(), 3);
        drop(client.amp().set_fast_gain(4).await.unwrap_err());

        client.amp().set_conversion_gain(8_192).await.unwrap();
        assert_eq!(client.amp().conversion_gain().await.unwrap(), 8_192);
        drop(client.amp().set_conversion_gain(1000).await.unwrap_err());

        client.amp().set_lld(64).await.unwrap();
        assert_eq!(client.amp().lld().await.unwrap(), 64);
        drop(client.amp().set_lld(8_192).await.unwrap_err());

        client.amp().set_uld(8_000).await.unwrap();
        assert_eq!(client.amp().uld().await.unwrap(), 8_000);
        drop(client.amp().set_uld(8_192).await.unwrap_err());

        client.amp().set_pole_zero(1234).await.unwrap();
        drop(client.amp().set_pole_zero(4_096).await.unwrap_err());
        client.amp().start_auto_pz().await.unwrap();
        assert_eq!(client.amp().pole_zero().await.unwrap(), (true, 1234));
        client.amp().stop_auto_pz().await.unwrap();
        assert_eq!(client.amp().pole_zero().await.unwrap(), (false, 1234));

        let blr = client.amp().set_bl_restore(10.0).await.unwrap();
        assert!(!blr.is_rounded());
        assert_eq!(client.amp().bl_restore().await.unwrap(), 10.0_f64);
        client.amp().set_auto_bl_restore(false).await.unwrap();
        assert!(!client.amp().auto_bl_restore().await.unwrap());
        client.amp().set_lfr(true).await.unwrap();
        assert!(client.amp().lfr().await.unwrap());
        client
            .amp()
            .set_input_polarity(Polarity::Negative)
            .await
            .unwrap();
        assert_eq!(
            client.amp().input_polarity().await.unwrap(),
            Polarity::Negative
        );
        let aux = client.amp().set_aux_threshold(2.5, 0).await.unwrap();
        assert!(!aux.is_rounded());
        assert!((client.amp().aux_threshold(0).await.unwrap() - 2.5).abs() < 1e-6_f64);
        drop(client.amp().set_aux_threshold(2.5, 2).await.unwrap_err());
        drop(client.amp().aux_threshold(2).await.unwrap_err());
    }

    #[tokio::test]
    async fn audio_controls_round_trip() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        client
            .audio()
            .set_headphone_volume(AudioVolume::Loud)
            .await
            .unwrap();
        assert_eq!(
            client.audio().headphone_volume().await.unwrap(),
            AudioVolume::Loud
        );
        client
            .audio()
            .set_speaker_volume(AudioVolume::Mute)
            .await
            .unwrap();
        assert_eq!(
            client.audio().speaker_volume().await.unwrap(),
            AudioVolume::Mute
        );
        client
            .audio()
            .set_clicker_sensitivity(ClickerSensitivity::Maximum)
            .await
            .unwrap();
        assert_eq!(
            client.audio().clicker_sensitivity().await.unwrap(),
            ClickerSensitivity::Maximum
        );
        client.audio().set_clicker_enabled(false).await.unwrap();
        assert!(!client.audio().clicker_enabled().await.unwrap());
    }

    #[tokio::test]
    async fn cooler_controls_round_trip_and_crm_limits() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        let cs = client.cooler().status().await.unwrap();
        assert!(cs.cooler_enabled);
        assert!((cs.detector_temp - 85.0).abs() < 1e-9_f64);
        assert!(
            (client
                .cooler()
                .crystal_temperature_c()
                .await
                .unwrap()
                .unwrap()
                - (-188.15))
                .abs()
                < 1e-6_f64
        );

        let tel = client.cooler().telemetry().await.unwrap();
        assert!((tel.crystal_temp_c.unwrap() - (-188.15)).abs() < 1e-6_f64);
        assert_eq!(tel.battery_pct, Some(92));
        let gps = tel.gps.unwrap();
        assert!((gps.latitude - 52.52).abs() < 1e-6_f64);
        assert!((gps.longitude - 13.405).abs() < 1e-6_f64);

        let vmon3 = client.cooler().vmon3().await.unwrap();
        assert_eq!(vmon3.batt_life, 92);
        let hprds = client.cooler().hprds().await.unwrap();
        assert_eq!(hprds.gammas, 420);

        let dv = client.cooler().set_drive_voltage(7.25).await.unwrap();
        assert!(!dv.is_rounded());
        assert!((client.cooler().drive_voltage().await.unwrap() - 7.25).abs() < 1e-6_f64);
        drop(client.cooler().set_drive_voltage(13.0).await.unwrap_err());

        client.cooler().set_setpoint(100).await.unwrap();
        assert!(
            (client.cooler().status().await.unwrap().cooler_set_point - 100.0).abs() < 1e-6_f64
        );
        drop(client.cooler().set_setpoint(89).await.unwrap_err());
        drop(client.cooler().set_setpoint(151).await.unwrap_err());

        assert!((client.cooler().dose_rate().await.unwrap() - 0.15).abs() < 1e-5);
        assert_eq!(client.cooler().neutron_count().await.unwrap(), 3);
        assert_eq!(client.cooler().neutron_rate().await.unwrap(), 3);
        assert_eq!(client.cooler().count_rate_meter(3).await.unwrap(), 99);
        assert_eq!(client.cooler().gps().await.unwrap(), Some(gps));

        // Legacy Detective rejects CRM index 3 with UnsupportedFeature
        let legacy =
            DetectiveXUsb::from_transport(MockUsbTransport::new(DetectiveUsbVariant::Detective));
        assert!(matches!(
            legacy.cooler().count_rate_meter(3).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn fallbacks_for_vmon_binary_and_show_snum_rejections_work() {
        struct RejectVmonAndSnum {
            inner: MockUsbTransport,
        }

        impl UsbTransport for RejectVmonAndSnum {
            fn fs_dialog<'tx>(
                &'tx mut self,
                tx: &'tx [u8],
                expected_rx_len: usize,
            ) -> crate::transport::BoxFuture<'tx, Result<Vec<u8>>> {
                if let Some(cmd_bytes) = tx.first_chunk::<2>() {
                    let cmd = u16::from_le_bytes(*cmd_bytes);
                    if cmd == opcodes::SHOW_VMON_BINARY || cmd == opcodes::SHOW_SNUM {
                        return Box::pin(async { Ok(vec![0x83, 0x85]) });
                    }
                }
                self.inner.fs_dialog(tx, expected_rx_len)
            }

            fn hs_dialog<'tx>(
                &'tx mut self,
                tx: &'tx [u8],
                max_rx_len: usize,
            ) -> crate::transport::BoxFuture<'tx, Result<Vec<u8>>> {
                self.inner.hs_dialog(tx, max_rx_len)
            }

            fn raw_fs_read(
                &mut self,
                max_rx_len: usize,
            ) -> crate::transport::BoxFuture<'_, Result<Vec<u8>>> {
                self.inner.raw_fs_read(max_rx_len)
            }

            fn raw_fs_write<'tx>(
                &'tx mut self,
                tx: &'tx [u8],
            ) -> crate::transport::BoxFuture<'tx, Result<()>> {
                self.inner.raw_fs_write(tx)
            }

            fn serial_number(&self) -> Option<&str> {
                self.inner.serial_number()
            }

            fn variant(&self) -> DetectiveUsbVariant {
                self.inner.variant()
            }
        }

        let mut mock =
            MockUsbTransport::new(DetectiveUsbVariant::Detective).with_serial("USB-FALLBACK-42");
        mock.set_detector_temp_k(88.15);
        let client = DetectiveXUsb::connect_transport(RejectVmonAndSnum { inner: mock })
            .await
            .unwrap();

        // SystemControl::serial() falls back to USB descriptor serial on CommandRejected
        assert_eq!(client.system().serial().await.unwrap(), "USB-FALLBACK-42");

        // CoolerControl::crystal_temperature_c() & telemetry() fall back to SHOW_DETECTOR_TEMPERATURE (0x00FC)
        let temp_c = client
            .cooler()
            .crystal_temperature_c()
            .await
            .unwrap()
            .unwrap();
        assert!((temp_c - (88.15 - 273.15)).abs() < 1e-4_f64);
        let tel = client.cooler().telemetry().await.unwrap();
        assert!((tel.crystal_temp_c.unwrap() - (88.15 - 273.15)).abs() < 1e-4_f64);

        // Non-positive Kelvin yields Ok(None), matching telemetry() and HTTP
        let mut zero_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        zero_mock.set_detector_temp_k(0.0);
        let zero_client = DetectiveXUsb::from_transport(zero_mock);
        assert_eq!(
            zero_client.cooler().crystal_temperature_c().await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn gate_control_sends_single_frame_with_zero_fallthrough() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::from_transport(mock);

        for (mode, expected_opcode) in [
            (GateMode::Coincident, opcodes::SET_GATE_COINCIDENT),
            (GateMode::Anticoincident, opcodes::SET_GATE_ANTICOINCIDENT),
            (GateMode::Inhibit, opcodes::SET_GATE_INHIBIT),
            (GateMode::Off, opcodes::SET_GATE_OFF),
        ] {
            client.gate().set_mode(mode).await.unwrap();
            assert_eq!(client.gate().mode().await.unwrap(), mode);

            let ex = client.inner.lock().await.transport.exchanges().to_vec();
            // Last two exchanges: 1 SET_GATE_* + 1 SHOW_GATE (NEVER a trailing SET_VOLTAGE_COOLER 0x01A7!)
            let set_ex = ex.iter().rev().nth(1).unwrap();
            assert_eq!(set_ex.kind, UsbExchangeKind::FsDialog);
            let sent_cmd = u16::from_le_bytes(*set_ex.tx.first_chunk::<2>().unwrap());
            assert_eq!(sent_cmd, expected_opcode);
            assert!(
                !ex.iter().any(|item| {
                    item.tx.first_chunk::<2>().is_some_and(|bytes| {
                        u16::from_le_bytes(*bytes) == opcodes::SET_VOLTAGE_COOLER
                    })
                }),
                "GateControl must NEVER fall through into SET_VOLTAGE_COOLER (0x01A7)"
            );
        }

        client.gate().set_route(true).await.unwrap();
        assert!(client.gate().route().await.unwrap());
    }

    #[tokio::test]
    async fn hv_controls_enforce_bounds_and_status_bits() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        assert_eq!(client.hv().limit(), 5_000);
        assert!(matches!(
            client.hv().set_target(5_001).await,
            Err(DetectiveXError::InvalidParameter {
                name: "hv_target_volts",
                ..
            })
        ));
        client.hv().set_target(3_250).await.unwrap();
        assert_eq!(client.hv().target().await.unwrap(), 3_250);
        assert!(!client.hv().is_enabled().await.unwrap());
        client.hv().enable().await.unwrap();
        assert!(client.hv().is_enabled().await.unwrap());
        assert_eq!(client.hv().actual().await.unwrap(), 3_250);
        client.hv().set_polarity(Polarity::Negative).await.unwrap();
        assert_eq!(client.hv().polarity().await.unwrap(), Polarity::Negative);
        let hv_st = client.hv().status().await.unwrap();
        assert!(hv_st.enabled);
        assert_eq!(hv_st.target_volts, 3_250.0_f64);
        assert_eq!(hv_st.actual_volts, 3_250.0_f64);
        assert_eq!(hv_st.polarity, Some(Polarity::Negative));
        assert!(!client.hv().overload().await.unwrap());
        assert_eq!(client.hv().shutdown_mode(), HvShutdownMode::Smart);
        client
            .hv()
            .set_shutdown_mode(HvShutdownMode::Ttl)
            .await
            .unwrap();
        client
            .hv()
            .set_shutdown_temperature_c(-150.0)
            .await
            .unwrap();
        assert!((client.hv().shutdown_temperature_c().await.unwrap() - (-150.0)).abs() < 1e-5);
        client.hv().set_dim(true).await.unwrap();
        assert!(client.hv().is_dim().await.unwrap());
        assert_eq!(client.hv().health().await.unwrap(), 0);
        client.hv().clear_health().await.unwrap();
        assert_eq!(client.hv().recommended().await.unwrap(), "+3000V");
        client.hv().disable().await.unwrap();
        // Negative polarity sets bit 0 (0x01) while bit 2 (0x04) is clear -> MUST report disabled!
        assert!(!client.hv().is_enabled().await.unwrap());
        let hv_off = client.hv().status().await.unwrap();
        assert!(!hv_off.enabled);
        assert_eq!(hv_off.polarity, Some(Polarity::Negative));
    }

    #[tokio::test]
    async fn insight_controls_enforce_minmax_bounds_and_read_waveform() {
        let mut dx_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx_mock.set_sample_waveform(vec![0xFFFF_FFFC, 0, 128, 512]);
        let dx = DetectiveXUsb::connect_transport(dx_mock).await.unwrap();

        dx.inner.lock().await.transport.clear_exchanges();
        dx.acquisition()
            .set_mode(AcquisitionMode::Sample)
            .await
            .unwrap();
        {
            let ex = dx.inner.lock().await.transport.exchanges().to_vec();
            assert_eq!(
                ex.first().map(|item| item.tx.as_slice()),
                Some([0x03_u8, 0x00, 0x02, 0x00].as_slice())
            ); // 4-byte 0-arg CLEAR_ALL
            assert_eq!(
                ex.get(1).map(|item| item.tx.as_slice()),
                Some([0x44_u8, 0x00, 0x02, 0x00].as_slice())
            ); // SET_MODE_SAMPLE
        }
        dx.insight()
            .set_trigger_mode(SampleTriggerMode::PeakDetect)
            .await
            .unwrap();
        assert_eq!(
            dx.insight().trigger_mode().await.unwrap(),
            SampleTriggerMode::PeakDetect
        );
        dx.insight().set_delay(1_000).await.unwrap();
        assert_eq!(dx.insight().delay().await.unwrap(), 1_000);
        drop(dx.insight().set_delay(0x0001_0000).await.unwrap_err());
        dx.insight().set_length(512).await.unwrap();
        assert_eq!(dx.insight().length().await.unwrap(), 512);
        drop(dx.insight().set_length(128).await.unwrap_err());
        drop(dx.insight().set_length(4_097).await.unwrap_err());
        dx.insight().set_roi(256).await.unwrap();
        assert_eq!(dx.insight().roi().await.unwrap(), 256);
        drop(dx.insight().set_roi(513).await.unwrap_err());

        dx.insight().set_threshold(-500).await.unwrap();
        dx.insight().set_auto_threshold(false).await.unwrap();
        assert!(!dx.insight().auto_threshold().await.unwrap());
        assert_eq!(dx.insight().threshold().await.unwrap(), (false, -500_i32));
        dx.insight()
            .set_positive_threshold(10_000_000)
            .await
            .unwrap();
        assert_eq!(dx.insight().positive_threshold().await.unwrap(), 10_000_000);
        drop(
            dx.insight()
                .set_positive_threshold(0x0100_0000)
                .await
                .unwrap_err(),
        );
        dx.insight().set_negative_threshold(-2_000).await.unwrap();
        assert_eq!(dx.insight().negative_threshold().await.unwrap(), -2_000_i32);
        drop(dx.insight().set_negative_threshold(1).await.unwrap_err());
        drop(
            dx.insight()
                .set_negative_threshold(-0x007F_FFFD)
                .await
                .unwrap_err(),
        );

        dx.insight().trigger_sample().await.unwrap();
        let wave = dx.insight().read_waveform(4).await.unwrap();
        assert_eq!(wave.samples, vec![-4_i32, 0_i32, 128_i32, 512_i32]);
        assert_eq!(wave.raw_words, vec![0xFFFF_FFFC, 0, 128, 512]);
    }

    #[tokio::test]
    async fn list_mode_controls_and_stream_mutex_release_work() {
        let mut dx_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx_mock.push_list_events(&[0x0000_0100, 0x8000_0001, 0x0000_0200, 0x0000_0300]);
        let dx = DetectiveXUsb::connect_transport(dx_mock).await.unwrap();

        // List Mode + UsbListStream (acquires mutex per batch!)
        dx.acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();
        assert_eq!(
            dx.acquisition().mode().await.unwrap(),
            AcquisitionMode::List
        );

        let batch1 = dx.list_mode().read_batch(8).await.unwrap();
        assert_eq!(batch1.len(), 2);
        assert_eq!(batch1.events.first().unwrap().raw(), 0x0000_0100);
        assert_eq!(
            batch1
                .events
                .get(1)
                .copied()
                .map(crate::types::ListEvent::is_time_word),
            Some(true)
        );
        assert!(batch1.host_filetime.is_some());

        let mut stream = dx.list_mode().stream(8);
        assert_eq!(stream.chunk_bytes(), 8);
        let next = stream.next_batch().await.unwrap().unwrap();
        assert_eq!(next.len(), 2);
        assert_eq!(next.events.first().unwrap().raw(), 0x0000_0200);
        assert_eq!(
            next.events
                .get(1)
                .copied()
                .map(crate::types::ListEvent::raw),
            Some(0x0000_0300)
        );
        assert_eq!(stream.total_events(), 2);
        assert_eq!(stream.total_bytes(), 8);
        // Mutex is unlocked between batches: concurrent call on `dx` succeeds immediately!
        assert_eq!(
            dx.acquisition().mode().await.unwrap(),
            AcquisitionMode::List
        );
        // Drained FIFO returns Ok(None)
        assert!(stream.next_batch().await.unwrap().is_none());

        // Original Detective (PID 0x0010) rejects List Mode with UnsupportedFeature
        let det =
            DetectiveXUsb::from_transport(MockUsbTransport::new(DetectiveUsbVariant::Detective));
        assert!(matches!(
            det.acquisition().set_mode(AcquisitionMode::List).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));
        assert!(matches!(
            det.list_mode().read_batch(64).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));
        let mut det_stream = det.list_mode().stream(64);
        assert!(matches!(
            det_stream.next_batch().await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                ..
            })
        ));

        // List Mode counter index validation (0..=1)
        dx.list_mode().set_counter_enabled(1, true).await.unwrap();
        assert!(dx.list_mode().counter_enabled(1).await.unwrap());
        drop(
            dx.list_mode()
                .set_counter_enabled(2, true)
                .await
                .unwrap_err(),
        );
        drop(dx.list_mode().counter_enabled(2).await.unwrap_err());
    }

    #[tokio::test]
    async fn nuclide_controls_round_trip() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        let nuc = client.nuclide().status().await.unwrap();
        assert_eq!(nuc.version, "ID-3.0");
        assert_eq!(nuc.isotope_count, 2);
        assert_eq!(nuc.report_lines, 1);
        assert!(nuc.auto_calibration_enabled);
        assert_eq!(nuc.calibration_interval, CalibrationInterval::Minutes60);

        client.nuclide().identify().await.unwrap();
        client.nuclide().set_mode(1).await.unwrap();
        assert_eq!(client.nuclide().mode().await.unwrap(), 1);
        drop(client.nuclide().set_mode(2).await.unwrap_err());
        assert_eq!(
            client.nuclide().isotopes().await.unwrap(),
            vec!["Cs-137".to_owned(), "Co-60".to_owned()]
        );
        assert_eq!(
            client.nuclide().report().await.unwrap(),
            vec!["Cs-137 (661.7 keV) CONF=98%".to_owned()]
        );
        let line = client.nuclide().line_identifier(0).await.unwrap();
        assert!((line[0] - 661.66).abs() < 1e-2);
        let integ = client.nuclide().integral_identifier(0).await.unwrap();
        assert!((integ[0] - 15_000.0).abs() < 1e-2);
        let ratio = client.nuclide().ratio_identifier(0).await.unwrap();
        assert!((ratio[0] - 1.0).abs() < 1e-5);
        assert!(client.nuclide().boolean_identifier(0).await.unwrap());

        client.nuclide().disable_auto_calibration().await.unwrap();
        assert!(!client.nuclide().auto_calibration().await.unwrap());
        client
            .nuclide()
            .set_calibration_interval(CalibrationInterval::Minutes120)
            .await
            .unwrap();
        assert_eq!(
            client.nuclide().calibration_interval().await.unwrap(),
            CalibrationInterval::Minutes120
        );
        // CLEAR_NUCLIDE_ALL (0x00D0) clears nuclides destructively
        client.nuclide().clear_nuclides().await.unwrap();
        assert_eq!(
            client.nuclide().isotopes().await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn presets_and_stabilizer_controls_round_trip() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        let lt = client
            .presets()
            .set_live_time(Duration::from_millis(1_010))
            .await
            .unwrap();
        assert!(lt.is_rounded());
        assert_eq!(lt.applied, Duration::from_millis(1_020));
        assert_eq!(
            client.presets().live_time().await.unwrap(),
            Some(Duration::from_millis(1_020))
        );

        let rt = client
            .presets()
            .set_real_time(Duration::from_secs(60))
            .await
            .unwrap();
        assert!(!rt.is_rounded());
        assert_eq!(
            client.presets().real_time().await.unwrap(),
            Some(Duration::from_secs(60))
        );

        let pst = client.presets().status().await.unwrap();
        assert_eq!(pst.live_time, Some(Duration::from_millis(1_020)));
        assert_eq!(pst.real_time, Some(Duration::from_secs(60)));

        client.presets().set_integral(50_000).await.unwrap();
        assert_eq!(client.presets().integral().await.unwrap(), 50_000);
        client.presets().set_peak(2_500).await.unwrap();
        assert_eq!(client.presets().peak().await.unwrap(), 2_500);
        client.presets().set_overflow(true).await.unwrap();
        assert!(client.presets().overflow().await.unwrap());
        client.presets().set_mda(12.5, 3).await.unwrap();
        assert!((client.presets().mda(3).await.unwrap() - 12.5).abs() < 1e-5);
        client.presets().set_uncertainty(2.5).await.unwrap();
        assert!((client.presets().uncertainty().await.unwrap() - 2.5).abs() < 1e-5);
        client.presets().set_uncertainty_roi(100, 50).await.unwrap();
        assert_eq!(client.presets().uncertainty_roi().await.unwrap(), (100, 50));

        client.presets().clear_all().await.unwrap();
        assert_eq!(client.presets().live_time().await.unwrap(), None);
        assert_eq!(client.presets().real_time().await.unwrap(), None);
        assert_eq!(client.presets().integral().await.unwrap(), 0);
        assert_eq!(client.presets().peak().await.unwrap(), 0);

        // Stabilizer
        client.stabilizer().enable_gain().await.unwrap();
        client
            .stabilizer()
            .set_gain_window(4_096, 32)
            .await
            .unwrap();
        client.stabilizer().enable_zero().await.unwrap();
        client.stabilizer().set_zero_window(128, 16).await.unwrap();
        drop(
            client
                .stabilizer()
                .set_gain_window(0x4000, 10)
                .await
                .unwrap_err(),
        );

        let stab = client.stabilizer().status().await.unwrap();
        assert!(stab.gain.enabled);
        assert_eq!(stab.gain.center_channel, 4_096);
        assert_eq!(stab.gain.width_channels, 32);
        assert!(stab.zero.enabled);
        assert_eq!(stab.zero.center_channel, 128);
        assert_eq!(stab.zero.width_channels, 16);

        client
            .stabilizer()
            .set_peak_alignment(PeakAlignmentMode::Manual)
            .await
            .unwrap();
        let (pa_mode, _) = client.stabilizer().peak_alignment().await.unwrap();
        assert_eq!(pa_mode, PeakAlignmentMode::Manual);
        client.stabilizer().set_gain_adjustment(-500).await.unwrap();
        assert_eq!(
            client.stabilizer().gain_adjustment().await.unwrap(),
            -500_i32
        );
        drop(
            client
                .stabilizer()
                .set_gain_adjustment(0x0001_0000)
                .await
                .unwrap_err(),
        );
        drop(
            client
                .stabilizer()
                .set_zero_adjustment(-0x0001_0000)
                .await
                .unwrap_err(),
        );
        client.stabilizer().disable_gain().await.unwrap();
        client.stabilizer().disable_zero().await.unwrap();
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_usb_control_types() {
        let shutdown = HvShutdownMode::Ttl;
        assert_eq!(
            serde_json::from_str::<HvShutdownMode>(&serde_json::to_string(&shutdown).unwrap())
                .unwrap(),
            shutdown
        );
        let align = PeakAlignmentMode::Manual;
        assert_eq!(
            serde_json::from_str::<PeakAlignmentMode>(&serde_json::to_string(&align).unwrap())
                .unwrap(),
            align
        );
        let trigger = SampleTriggerMode::Gate;
        assert_eq!(
            serde_json::from_str::<SampleTriggerMode>(&serde_json::to_string(&trigger).unwrap())
                .unwrap(),
            trigger
        );
        let clock = InstrumentClock {
            day: 21,
            hour: 16,
            minute: 30,
            month: 12,
            second: 0,
            year: 2026,
        };
        assert_eq!(
            serde_json::from_str::<InstrumentClock>(&serde_json::to_string(&clock).unwrap())
                .unwrap(),
            clock
        );
        let nuc = NuclideIdStatus {
            auto_calibration_enabled: true,
            calibration_interval: CalibrationInterval::Minutes90,
            isotope_count: 2,
            mode: 1,
            report_lines: 1,
            version: "ID-3.0".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<NuclideIdStatus>(&serde_json::to_string(&nuc).unwrap()).unwrap(),
            nuc
        );
    }

    #[tokio::test]
    async fn shaping_controls_enforce_bounds_and_idm200_rule() {
        let mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let client = DetectiveXUsb::connect_transport(mock).await.unwrap();

        // Shaping control on Detective-X accepts 0.8..=23.0 us
        assert!((client.shaping().rise_time_min_us().await.unwrap() - 0.8).abs() < 1e-9_f64);
        let rt = client.shaping().set_rise_time_us(0.8).await.unwrap();
        assert!(!rt.is_rounded());
        assert!((client.shaping().rise_time_us().await.unwrap() - 0.8).abs() < 1e-9_f64);
        let rt_round = client.shaping().set_rise_time_us(4.15).await.unwrap();
        assert!(rt_round.is_rounded());
        assert!((rt_round.applied - 4.2).abs() < 1e-9_f64);
        assert!((client.shaping().rise_time_us().await.unwrap() - 4.2).abs() < 1e-9_f64);

        let ft = client.shaping().set_flat_top_us(1.2).await.unwrap();
        assert!(!ft.is_rounded());
        assert!((client.shaping().flat_top_us().await.unwrap() - 1.2).abs() < 1e-9_f64);
        let corr_pos = client
            .shaping()
            .set_flat_top_correction(0.25)
            .await
            .unwrap();
        assert!(!corr_pos.is_rounded());
        assert!((client.shaping().flat_top_correction().await.unwrap() - 0.25).abs() < 1e-9_f64);
        let corr_neg = client
            .shaping()
            .set_flat_top_correction(-0.5)
            .await
            .unwrap();
        assert!(!corr_neg.is_rounded());
        assert!((client.shaping().flat_top_correction().await.unwrap() - (-0.5)).abs() < 1e-9_f64);
        let delay = client.shaping().set_collection_delay(1.5).await.unwrap();
        assert!(!delay.is_rounded());
        assert!((client.shaping().collection_delay().await.unwrap() - 1.5).abs() < 1e-9_f64);
        client.shaping().start_optimize().await.unwrap();
        client.shaping().stop_optimize().await.unwrap();

        // IDM-200 with ver[3] == 'M' ("DETM-350") enforces 3.2..=23.0 us even via from_transport!
        let idm_mock = MockUsbTransport::new(DetectiveUsbVariant::Idm200);
        let idm_client = DetectiveXUsb::from_transport(idm_mock);
        assert!((idm_client.shaping().rise_time_min_us().await.unwrap() - 3.2).abs() < 1e-9_f64);
        assert!(matches!(
            idm_client.shaping().set_rise_time_us(3.0).await,
            Err(DetectiveXError::InvalidParameter {
                name: "shaping_risetime_us",
                ..
            })
        ));
        let ok_idm = idm_client.shaping().set_rise_time_us(3.2).await.unwrap();
        assert!(!ok_idm.is_rounded());
        assert!((idm_client.shaping().rise_time_us().await.unwrap() - 3.2).abs() < 1e-9_f64);
    }

    #[tokio::test]
    async fn system_controls_rtc_order_and_raw_escape_hatches_work() {
        let dx_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let dx = DetectiveXUsb::connect_transport(dx_mock).await.unwrap();

        assert_eq!(dx.system().version().await.unwrap(), "DETX-410");
        assert_eq!(dx.system().serial().await.unwrap(), "MOCK-DX-0001");
        let mask = dx.system().features_mask().await.unwrap();
        assert_ne!(mask[3] & protocol::MIOFEAT_PINGPONG_W3_BIT, 0);

        dx.inner.lock().await.transport.clear_exchanges();
        let clock = InstrumentClock {
            day: 21,
            hour: 16,
            minute: 30,
            month: 12,
            second: 45,
            year: 2026,
        };
        dx.system().set_clock(clock).await.unwrap();
        {
            let set_date_tx = dx
                .inner
                .lock()
                .await
                .transport
                .exchanges()
                .first()
                .unwrap()
                .tx
                .clone();
            // SET_DATE (0x002D) sends big-endian (day=21, month=12, year_2digit=26)
            assert_eq!(
                set_date_tx.get(0..4),
                Some([0x2D_u8, 0x00, 0x02, 0x00].as_slice())
            );
            assert_eq!(set_date_tx.get(4..8), Some(21_u32.to_be_bytes().as_slice()));
            assert_eq!(
                set_date_tx.get(8..12),
                Some(12_u32.to_be_bytes().as_slice())
            );
            assert_eq!(
                set_date_tx.get(12..16),
                Some(26_u32.to_be_bytes().as_slice())
            );
        }
        assert_eq!(dx.system().clock().await.unwrap(), clock);
        // 2-digit year input normalizes cleanly to 2000 + y on readback
        let clock_2d = InstrumentClock { year: 26, ..clock };
        dx.system().set_clock(clock_2d).await.unwrap();
        assert_eq!(dx.system().clock().await.unwrap(), clock);
        drop(
            dx.system()
                .set_clock(InstrumentClock {
                    year: 1999,
                    ..clock
                })
                .await
                .unwrap_err(),
        );

        dx.system().set_app_data("LOC", "BAY-3").await.unwrap();
        assert_eq!(dx.system().app_data("LOC").await.unwrap(), "BAY-3");
        assert_ne!(dx.system().configuration(0).await.unwrap(), "");

        // Typed telemetry/nuclide text & indexed queries (full parity without ASCII adapter)
        assert_ne!(dx.cooler().status_text().await.unwrap(), "");
        assert_ne!(dx.cooler().vmon_text(0).await.unwrap(), "");
        assert_ne!(dx.cooler().hprds_text(0).await.unwrap(), "");
        assert_eq!(
            dx.cooler().hprds_at(0).await.unwrap(),
            dx.cooler().hprds().await.unwrap()
        );
        assert_ne!(dx.cooler().gps_raw(0).await.unwrap(), "");
        let report_count = dx.nuclide().report_line_count(0).await.unwrap();
        if report_count > 0 {
            assert_ne!(dx.nuclide().report_line(0).await.unwrap(), "");
        }

        let info = dx.system().device_info().await.unwrap();
        assert_eq!(info.model, "Detective-X");
        assert_eq!(info.serial.as_deref(), Some("MOCK-DX-0001"));
        assert_eq!(info.firmware_version.as_deref(), Some("DETX-410"));

        // Raw escape hatches
        dx.system()
            .raw_set_u32(opcodes::SET_HV, 2_800)
            .await
            .unwrap();
        assert_eq!(
            dx.system()
                .raw_query_u32(opcodes::SHOW_GAIN_COARSE)
                .await
                .unwrap(),
            1
        );
        dx.system().raw_cmd(opcodes::BACKDOOR).await.unwrap();
        let raw_tx = protocol::build_fs_frame(opcodes::SHOW_GAIN_COARSE, 6, &[]);
        let raw_rx = dx
            .system()
            .raw_fs_exchange(&raw_tx, 6, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(raw_rx.len(), 6);
        assert_eq!(raw_rx.get(0..2), Some([0_u8, 0].as_slice()));
    }

    #[test]
    fn usb_gps_parser_enforces_wgs84_and_null_island_rules() {
        assert_eq!(parse_usb_gps_fix("0.0,0.0"), None);
        assert_eq!(parse_usb_gps_fix("91.0,10.0"), None);
        assert_eq!(parse_usb_gps_fix("10.0,-181.0"), None);
        assert_eq!(parse_usb_gps_fix("not-a-fix"), None);
        assert_eq!(
            parse_usb_gps_fix("0.0, -0.1"),
            Some(GpsFix {
                latitude: 0.0,
                longitude: -0.1
            })
        );
        assert_eq!(
            parse_usb_gps_fix("51.5, 0.0"),
            Some(GpsFix {
                latitude: 51.5,
                longitude: 0.0
            })
        );
    }
}
