//! High-voltage bias supply, shutdown mode, and SMART-1 detector controls.
//!
//! Encodes HV status bitfields, shutdown modes, and USB vs. RS-232 string buffer lengths
//! for ORTEC `digiDART` and `digiDART-LF` instruments.

use crate::device::{DigiDart, std_string_len};
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::status::StateOfHealth;
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport, TransportKind};

/// Bias supply polarity or amplifier input polarity.
///
/// Note on wire encodings:
/// - `SHOW_HV_POLARITY` (`0x00D1`), `SET_HV_POLARITY` (`0x00F4`), and `SHOW_GAIN_POLARITY`
///   (`0x0072`) encode `0` as [`Polarity::Negative`] and non-zero (`1`) as [`Polarity::Positive`].
/// - By contrast, bit `0` of the 16-bit status word inside `$M` / `$D` (`SHOW_STATUS` /
///   `SHOW_HV`) encodes `0` as positive and `1` as negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Polarity {
    /// Negative polarity (`0` on `SET_HV_POLARITY` / `SHOW_HV_POLARITY` / `SHOW_GAIN_POLARITY`).
    Negative,
    /// Positive polarity (`1` on `SET_HV_POLARITY` / `SHOW_HV_POLARITY` / `SHOW_GAIN_POLARITY`).
    Positive,
}

impl Polarity {
    /// Decodes a `SHOW_HV_POLARITY` or `SHOW_GAIN_POLARITY` wire word (`0 => Negative`, else `Positive`).
    #[must_use]
    pub const fn from_wire_flag(raw: u32) -> Self {
        if raw == 0 {
            Self::Negative
        } else {
            Self::Positive
        }
    }

    /// Encodes this polarity for `SET_HV_POLARITY` (`Negative => 0`, `Positive => 1`).
    #[must_use]
    pub const fn to_wire_flag(self) -> u32 {
        match self {
            Self::Negative => 0,
            Self::Positive => 1,
        }
    }
}

/// Voltage and 16-bit bias supply status returned by `SHOW_HV`, `SHOW_HV_ACTUAL`, and `SHOW_HV_TARGET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HvReading {
    /// Raw 16-bit bias supply status bitfield (`digidart-mnl.pdf` p. 97).
    pub status: u32,
    /// Voltage in volts (`0..=5000`).
    pub voltage: u32,
}

impl HvReading {
    /// Bit 2: high voltage enabled (`1` = enabled, `0` = disabled).
    #[must_use]
    pub const fn enabled(self) -> bool {
        (self.status & (1 << 2)) != 0
    }

    /// Bit 0: bias supply polarity (`false` = positive, `true` = negative).
    #[must_use]
    pub const fn negative_polarity(self) -> bool {
        (self.status & (1 << 0)) != 0
    }

    /// Bit 1 (active-low): bias supply overload (`true` when bit 1 is `0`).
    #[must_use]
    pub const fn overloaded(self) -> bool {
        (self.status & (1 << 1)) == 0
    }
}

/// Supported high-voltage range reported by `LIST_HV` based on `SHOW_NAI` (`0x0106`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HvLimits {
    /// Maximum allowed bias voltage in volts (`1500` in NaI mode, `5000` in Ge mode).
    pub max_volts: u32,
    /// Minimum allowed bias voltage in volts (`0`).
    pub min_volts: u32,
}

/// High-voltage shutdown interlock mode (`SHOW_SHUTDOWN` / `SET_SHUTDOWN_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ShutdownMode {
    /// ORTEC standard shutdown (`1`, `SET_SHUTDOWN_ORTEC` `0x004D`).
    Ortec,
    /// SMART-1 detector shutdown (`2`, `SET_SHUTDOWN_SMART` `0x00D6`).
    Smart1,
    /// TTL shutdown (`0`, `SET_SHUTDOWN_TTL` `0x004E`).
    Ttl,
    /// Unrecognized raw shutdown index returned by firmware.
    Unknown(u32),
}

impl ShutdownMode {
    /// Decodes a `SHOW_SHUTDOWN` (`0x0090`) wire code (`0 => Ttl`, `1 => Ortec`, `2 => Smart1`).
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::Ttl,
            1 => Self::Ortec,
            2 => Self::Smart1,
            other => Self::Unknown(other),
        }
    }
}

/// Aggregated SMART-1 detector metadata, DIM enable flag, temperature, and state of health.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SmartDetectorInfo {
    /// Whether HV DIM mode is enabled (`SHOW_HV_DIM`).
    pub dim_enabled: bool,
    /// SMART-1 detector model string (`SHOW_DETECTOR_MODEL`).
    pub model: String,
    /// `true` if a SMART-1 / DIM detector appears present (non-empty serial/model or DIM enabled).
    pub present: bool,
    /// Recommended bias voltage ASCII string (`SHOW_HV_RECOMMEND`).
    pub recommended_voltage: String,
    /// SMART-1 detector serial number (`SHOW_DETECTOR_SNUM`).
    pub serial_number: String,
    /// State-of-health status word (`SHOW_HV_HEALTH`).
    pub state_of_health: StateOfHealth,
    /// Detector temperature in degrees Celsius (`SHOW_DETECTOR_TEMPERATURE`).
    pub temperature_c: f32,
    /// SMART-1 detector version string for index `0` (`SHOW_DETECTOR_VERSION`).
    pub version: String,
}

/// Borrowed handle exposing HV bias, shutdown interlock, and SMART-1 detector controls.
#[derive(Debug)]
pub struct HvControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> HvControl<'_, T> {
    /// Queries the actual measured high voltage and bias status (`SHOW_HV_ACTUAL`, `0x0077`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn actual_voltage(&self) -> Result<HvReading, DigiDartError> {
        let (voltage, status) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_HV_ACTUAL)
            .await?;
        Ok(HvReading { status, voltage })
    }

    /// Alias for [`Self::clear_state_of_health`] (`CLEAR_HV_HEALTH`, `0x00D3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_hv_health(&self) -> Result<CommandOutcome, DigiDartError> {
        self.clear_state_of_health().await
    }

    /// Clears latched HV/SMART-1 state-of-health faults (`CLEAR_HV_HEALTH`, `0x00D3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_state_of_health(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::CLEAR_HV_HEALTH, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the SMART-1 detector model string (`SHOW_DETECTOR_MODEL`, `0x00F8`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn detector_model(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_DETECTOR_MODEL, max_len)
            .await
    }

    /// Queries the SMART-1 detector serial number (`SHOW_DETECTOR_SNUM`, `0x00D5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn detector_serial_number(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_DETECTOR_SNUM, max_len)
            .await
    }

    /// Queries the SMART-1 detector temperature in degrees Celsius (`SHOW_DETECTOR_TEMPERATURE`, `0x00FC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn detector_temperature(&self) -> Result<f32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_f32(opcodes::SHOW_DETECTOR_TEMPERATURE)
            .await
    }

    /// Queries a SMART-1 detector version string (`SHOW_DETECTOR_VERSION`, `0x0109`).
    ///
    /// Uses a 128-byte string payload on USB and a 32-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn detector_version(&self, index: u32) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_DETECTOR_VERSION, index, max_len)
            .await
    }

    /// Queries whether HV DIM mode is enabled (`SHOW_HV_DIM`, `0x0115`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn dim_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_HV_DIM)
            .await?;
        Ok(raw != 0)
    }

    /// Disables high-voltage output (`DISABLE_HV`, opcode `0x000C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn disable(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::DISABLE_HV, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables high-voltage output (`ENABLE_HV`, opcode `0x0015`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors (for example, `HardwareFailure` if a
    /// shutdown interlock prevents enabling HV).
    #[tracing::instrument(skip(self))]
    pub async fn enable(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::ENABLE_HV, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the combined HV reading and bias status word (`SHOW_HV`, opcode `0x0076`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn hv_reading(&self) -> Result<HvReading, DigiDartError> {
        let (voltage, status) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_HV)
            .await?;
        Ok(HvReading { status, voltage })
    }

    /// Queries whether high-voltage output is enabled via `SHOW_HV` (`0x0076`, status bit 2).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn is_enabled(&self) -> Result<bool, DigiDartError> {
        Ok(self.hv_reading().await?.enabled())
    }

    /// Queries the supported shutdown mode list remotely (`LIST_SHUTDOWN`, opcode `0x0394`,
    /// 32-byte string payload / 34 bytes total on both USB and RS-232).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn list_shutdown_modes(&self) -> Result<String, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::LIST_SHUTDOWN, opcodes::STRING_LEN_LIST_SHUTDOWN)
            .await
    }

    /// Queries the configured HV polarity (`SHOW_HV_POLARITY`, `0x00D1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn polarity(&self) -> Result<Polarity, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_HV_POLARITY)
            .await?;
        Ok(Polarity::from_wire_flag(raw))
    }

    /// Queries a SMART-1 detector passthrough key (`SHOW_DETECTOR_CMD`, `0x00FE`).
    ///
    /// Uses a 180-byte string payload on USB and a 126-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `key` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn query_detector_cmd(&self, key: &str) -> Result<String, DigiDartError> {
        let max_len = app_data_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_str(opcodes::SHOW_DETECTOR_CMD, key, max_len)
            .await
    }

    /// Queries the recommended bias voltage string (`SHOW_HV_RECOMMEND`, `0x00D7`).
    ///
    /// Requests a 128-byte string payload on USB and a 32-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn recommended_voltage(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_HV_RECOMMEND, max_len)
            .await
    }

    /// Sends a passthrough command string to a SMART-1 detector (`SET_DETECTOR_CMD`, `0x00FD`).
    ///
    /// Uses [`RetryPolicy::Never`] because passthrough detector commands may be non-idempotent.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `cmd` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn send_detector_cmd(&self, cmd: &str) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_DETECTOR_CMD, cmd, RetryPolicy::Never)
            .await
    }

    /// Sets the SMART-1 detector model string (`SET_DETECTOR_MODEL`, `0x00F7`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `model` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_detector_model(&self, model: &str) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_DETECTOR_MODEL, model, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the SMART-1 detector serial number (`SET_DETECTOR_SNUM`, `0x00D4`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `serial` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_detector_serial_number(
        &self,
        serial: &str,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_DETECTOR_SNUM, serial, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables HV DIM mode (`ENABLE_HV_DIM` `0x0113` / `DISABLE_HV_DIM` `0x0114`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_dim_enabled(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_HV_DIM
        } else {
            opcodes::DISABLE_HV_DIM
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the HV polarity (`SET_HV_POLARITY`, `0x00F4`: `Negative => 0`, `Positive => 1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_polarity(&self, polarity: Polarity) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_HV_POLARITY,
                polarity.to_wire_flag(),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the recommended bias voltage string (`SET_HV_RECOMMEND`, `0x00F3`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_recommended_voltage(
        &self,
        value: &str,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_HV_RECOMMEND, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the HV shutdown mode by list index (`SET_SHUTDOWN`, `0x004C`, valid `0..=65_535`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 65_535`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_shutdown_index(&self, index: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(12, f64::from(index)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "shutdown index {index} out of bounds (expected 0..=65535)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_SHUTDOWN, index, RetryPolicy::WriteOnly)
            .await
    }

    /// Selects the HV shutdown mode (`SET_SHUTDOWN_TTL` / `_ORTEC` / `_SMART`, or `SET_SHUTDOWN`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `ShutdownMode::Unknown(idx)` exceeds `65_535`,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_shutdown_mode(
        &self,
        mode: ShutdownMode,
    ) -> Result<CommandOutcome, DigiDartError> {
        match mode {
            ShutdownMode::Ttl => {
                self.digi
                    .lock_protocol()
                    .await
                    .cmd_0(opcodes::SET_SHUTDOWN_TTL, RetryPolicy::WriteOnly)
                    .await
            }
            ShutdownMode::Ortec => {
                self.digi
                    .lock_protocol()
                    .await
                    .cmd_0(opcodes::SET_SHUTDOWN_ORTEC, RetryPolicy::WriteOnly)
                    .await
            }
            ShutdownMode::Smart1 => {
                self.digi
                    .lock_protocol()
                    .await
                    .cmd_0(opcodes::SET_SHUTDOWN_SMART, RetryPolicy::WriteOnly)
                    .await
            }
            ShutdownMode::Unknown(index) => self.set_shutdown_index(index).await,
        }
    }

    /// Sets the HV shutdown temperature threshold in degrees Celsius (`SET_SHUTDOWN_TEMPERATURE`, `0x00F9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `temp_celsius` is non-finite, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_shutdown_temperature(
        &self,
        temp_celsius: f32,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !temp_celsius.is_finite() {
            return Err(DigiDartError::InvalidParameter(format!(
                "shutdown temperature must be finite (got {temp_celsius})"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_f32(
                opcodes::SET_SHUTDOWN_TEMPERATURE,
                temp_celsius,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the target high voltage in volts (`SET_HV`, opcode `0x003B`, valid `0..=5000`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `volts > 5000`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_target_voltage(&self, volts: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(18, f64::from(volts)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "HV target voltage {volts} V out of bounds (expected 0..=5000)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_HV, volts, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries whether an HV shutdown condition is currently active (`SHOW_SHUTDOWN_ACTUAL`, `0x0091`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn shutdown_active(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_SHUTDOWN_ACTUAL)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the selected HV shutdown interlock mode (`SHOW_SHUTDOWN`, `0x0090`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn shutdown_mode(&self) -> Result<ShutdownMode, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_SHUTDOWN)
            .await?;
        Ok(ShutdownMode::from_wire(raw))
    }

    /// Queries the HV shutdown temperature threshold in degrees Celsius (`SHOW_SHUTDOWN_TEMPERATURE`, `0x00FA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn shutdown_temperature(&self) -> Result<f32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_f32(opcodes::SHOW_SHUTDOWN_TEMPERATURE)
            .await
    }

    /// Collects SMART-1 presence, serial, model, version, recommended HV, temperature, DIM flag,
    /// and state of health into a single [`SmartDetectorInfo`] snapshot.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors from any underlying query.
    #[tracing::instrument(skip(self))]
    pub async fn smart_detector_info(&self) -> Result<SmartDetectorInfo, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        let mut proto = self.digi.lock_protocol().await;
        let serial_number = proto
            .query_string(opcodes::SHOW_DETECTOR_SNUM, max_len)
            .await?;
        let model = proto
            .query_string(opcodes::SHOW_DETECTOR_MODEL, max_len)
            .await?;
        let version = proto
            .query_string_with_arg(opcodes::SHOW_DETECTOR_VERSION, 0, max_len)
            .await?;
        let recommended_voltage = proto
            .query_string(opcodes::SHOW_HV_RECOMMEND, max_len)
            .await?;
        let temperature_c = proto.query_f32(opcodes::SHOW_DETECTOR_TEMPERATURE).await?;
        let dim_enabled = proto.query_u32(opcodes::SHOW_HV_DIM).await? != 0;
        let state_of_health =
            StateOfHealth::from_raw(proto.query_u32(opcodes::SHOW_HV_HEALTH).await?);
        drop(proto);
        let present = !serial_number.is_empty() || !model.is_empty() || dim_enabled;
        Ok(SmartDetectorInfo {
            dim_enabled,
            model,
            present,
            recommended_voltage,
            serial_number,
            state_of_health,
            temperature_c,
            version,
        })
    }

    /// Queries HV/SMART-1 state of health (`SHOW_HV_HEALTH`, `0x00D2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn state_of_health(&self) -> Result<StateOfHealth, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_HV_HEALTH)
            .await?;
        Ok(StateOfHealth::from_raw(raw))
    }

    /// Queries the configured target high voltage and bias status (`SHOW_HV_TARGET`, `0x0078`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn target_voltage(&self) -> Result<HvReading, DigiDartError> {
        let (voltage, status) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_HV_TARGET)
            .await?;
        Ok(HvReading { status, voltage })
    }

    /// Queries allowed HV limits (`LIST_HV` logic via `SHOW_NAI`, `0x0106`).
    ///
    /// Returns `0..=1500` V when `SHOW_NAI != 0`, otherwise `0..=5000` V.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn voltage_limits(&self) -> Result<HvLimits, DigiDartError> {
        let is_nai = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_NAI)
            .await?
            != 0;
        Ok(HvLimits {
            max_volts: if is_nai { 1_500 } else { 5_000 },
            min_volts: 0,
        })
    }
}

pub(crate) const fn app_data_string_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_APP_DATA_USB,
        TransportKind::Serial => opcodes::STRING_LEN_APP_DATA_SERIAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::DigiDartModel;
    use crate::transport::mock::{MockTransport, RecordedExchange};

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("missing recorded exchange")
    }

    #[tokio::test]
    async fn hv_enable_disable_and_is_enabled() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        let mut enabled_payload = 2500_u32.to_be_bytes().to_vec();
        enabled_payload.extend_from_slice(&0b110_u32.to_be_bytes());
        handle.push_exchange_raw(0, 0, enabled_payload);
        let mut disabled_payload = 2500_u32.to_be_bytes().to_vec();
        disabled_payload.extend_from_slice(&0b010_u32.to_be_bytes());
        handle.push_exchange_raw(0, 0, disabled_payload);

        let dart = DigiDart::from_transport(mock);
        dart.hv().enable().await.unwrap();
        dart.hv().disable().await.unwrap();
        assert!(dart.hv().is_enabled().await.unwrap());
        assert!(!dart.hv().is_enabled().await.unwrap());

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 4);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::ENABLE_HV);
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::DISABLE_HV);
        assert_eq!(exchange_at(&log, 1).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_HV);
        assert_eq!(exchange_at(&log, 2).expected_rx_payload_len, 8);
        assert_eq!(exchange_at(&log, 2).retry, RetryPolicy::Idempotent);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_HV);
    }

    #[tokio::test]
    async fn hv_health_and_smart_detector_info_usb_vs_serial_lengths() {
        // USB: 128 B standard strings, 180 B DETECTOR_CMD
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_h = usb.handle();
        usb_h.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // SOH
        usb_h.push_exchange_raw(0, 0, vec![]); // clear_state_of_health
        usb_h.push_exchange_raw(0, 0, vec![]); // clear_hv_health
        // smart_detector_info sequence
        usb_h.push_exchange_raw(0, 0, padded_cstr("SM1-42", 128));
        usb_h.push_exchange_raw(0, 0, padded_cstr("GEM40P4", 128));
        usb_h.push_exchange_raw(0, 0, padded_cstr("v2.1", 128));
        usb_h.push_exchange_raw(0, 0, padded_cstr("+3000", 128));
        usb_h.push_exchange_raw(0, 0, (-188.25_f32).to_be_bytes().to_vec());
        usb_h.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        usb_h.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        usb_h.push_exchange_raw(0, 0, vec![]); // SET_DETECTOR_CMD
        usb_h.push_exchange_raw(0, 0, padded_cstr("OK", 180)); // SHOW_DETECTOR_CMD

        let dart_usb = DigiDart::from_transport(usb);
        assert_eq!(dart_usb.hv().state_of_health().await.unwrap().raw, 5);
        dart_usb.hv().clear_state_of_health().await.unwrap();
        dart_usb.hv().clear_hv_health().await.unwrap();
        let info = dart_usb.hv().smart_detector_info().await.unwrap();
        assert!(info.present);
        assert_eq!(info.serial_number, "SM1-42");
        assert_eq!(info.model, "GEM40P4");
        assert_eq!(info.version, "v2.1");
        assert_eq!(info.recommended_voltage, "+3000");
        assert!((info.temperature_c + 188.25).abs() < 1e-5);
        assert!(info.dim_enabled);
        assert!(info.state_of_health.is_healthy());
        dart_usb.hv().send_detector_cmd("PING").await.unwrap();
        assert_eq!(
            dart_usb.hv().query_detector_cmd("STAT").await.unwrap(),
            "OK"
        );

        let ulog = usb_h.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 3).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 4).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 5).opcode, opcodes::SHOW_DETECTOR_VERSION);
        assert_eq!(exchange_at(&ulog, 5).payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&ulog, 5).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 6).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 10).opcode, opcodes::SET_DETECTOR_CMD);
        assert_eq!(exchange_at(&ulog, 10).retry, RetryPolicy::Never);
        assert_eq!(exchange_at(&ulog, 11).opcode, opcodes::SHOW_DETECTOR_CMD);
        assert_eq!(exchange_at(&ulog, 11).expected_rx_payload_len, 180);

        // RS-232: 32 B standard strings, 126 B DETECTOR_CMD
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_h = ser.handle();
        ser_h.push_exchange_raw(0, 0, padded_cstr("", 32));
        ser_h.push_exchange_raw(0, 0, padded_cstr("", 32));
        ser_h.push_exchange_raw(0, 0, padded_cstr("", 32));
        ser_h.push_exchange_raw(0, 0, padded_cstr("", 32));
        ser_h.push_exchange_raw(0, 0, 22.0_f32.to_be_bytes().to_vec());
        ser_h.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        ser_h.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        ser_h.push_exchange_raw(0, 0, padded_cstr("RESP", 126));

        let dart_ser = DigiDart::from_transport(ser);
        let sinfo = dart_ser.hv().smart_detector_info().await.unwrap();
        assert!(!sinfo.present);
        assert_eq!(
            dart_ser.hv().query_detector_cmd("KEY").await.unwrap(),
            "RESP"
        );

        let slog = ser_h.recorded_exchanges();
        assert_eq!(exchange_at(&slog, 0).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&slog, 1).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&slog, 2).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&slog, 3).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&slog, 7).expected_rx_payload_len, 126);
    }

    #[tokio::test]
    async fn hv_polarity_uses_zero_negative_one_positive_wire_encoding() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());

        let dart = DigiDart::from_transport(mock);
        dart.hv().set_polarity(Polarity::Negative).await.unwrap();
        dart.hv().set_polarity(Polarity::Positive).await.unwrap();
        assert_eq!(dart.hv().polarity().await.unwrap(), Polarity::Negative);
        assert_eq!(dart.hv().polarity().await.unwrap(), Polarity::Positive);

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SET_HV_POLARITY);
        assert_eq!(exchange_at(&log, 0).payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SET_HV_POLARITY);
        assert_eq!(exchange_at(&log, 1).payload, 1_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_HV_POLARITY);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_HV_POLARITY);
    }

    #[tokio::test]
    async fn hv_remaining_setters_and_getters() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, vec![]); // set_recommended_voltage
        handle.push_exchange_raw(0, 0, vec![]); // set_shutdown_mode(Unknown(3))
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // dim_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_dim_enabled(true)
        handle.push_exchange_raw(0, 0, vec![]); // set_dim_enabled(false)
        handle.push_exchange_raw(0, 0, vec![]); // set_detector_serial_number
        handle.push_exchange_raw(0, 0, vec![]); // set_detector_model
        handle.push_exchange_raw(0, 0, padded_cstr("SN9", 128));
        handle.push_exchange_raw(0, 0, padded_cstr("MOD9", 128));
        handle.push_exchange_raw(0, 0, padded_cstr("REV2", 128));
        handle.push_exchange_raw(0, 0, padded_cstr("+2800", 128));
        handle.push_exchange_raw(0, 0, (-190.0_f32).to_be_bytes().to_vec());

        let dart = DigiDart::from_transport(mock);
        let hv = dart.hv();
        hv.set_recommended_voltage("+2800").await.unwrap();
        assert!(matches!(
            hv.set_shutdown_mode(ShutdownMode::Unknown(70_000)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        hv.set_shutdown_mode(ShutdownMode::Unknown(3))
            .await
            .unwrap();
        assert!(hv.dim_enabled().await.unwrap());
        hv.set_dim_enabled(true).await.unwrap();
        hv.set_dim_enabled(false).await.unwrap();
        hv.set_detector_serial_number("SN9").await.unwrap();
        hv.set_detector_model("MOD9").await.unwrap();
        assert_eq!(hv.detector_serial_number().await.unwrap(), "SN9");
        assert_eq!(hv.detector_model().await.unwrap(), "MOD9");
        assert_eq!(hv.detector_version(2).await.unwrap(), "REV2");
        assert_eq!(hv.recommended_voltage().await.unwrap(), "+2800");
        assert!((hv.detector_temperature().await.unwrap() + 190.0).abs() < 1e-5);

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SET_HV_RECOMMEND);
        assert_eq!(exchange_at(&log, 0).payload, b"+2800\0".to_vec());
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SET_SHUTDOWN);
        assert_eq!(exchange_at(&log, 1).payload, 3_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::ENABLE_HV_DIM);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::DISABLE_HV_DIM);
        assert_eq!(exchange_at(&log, 5).opcode, opcodes::SET_DETECTOR_SNUM);
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SET_DETECTOR_MODEL);
        assert_eq!(exchange_at(&log, 9).opcode, opcodes::SHOW_DETECTOR_VERSION);
        assert_eq!(exchange_at(&log, 9).payload, 2_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn hv_shutdown_modes_remote_list_and_temperature() {
        let mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 2_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 7_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // SHOW_SHUTDOWN_ACTUAL
        handle.push_exchange_raw(0, 0, vec![]); // TTL
        handle.push_exchange_raw(0, 0, vec![]); // ORTEC
        handle.push_exchange_raw(0, 0, vec![]); // SMART-1
        handle.push_exchange_raw(0, 0, vec![]); // index 2
        handle.push_exchange_raw(0, 0, padded_cstr("SHUT TTL ORT SMA", 32));
        handle.push_exchange_raw(0, 0, (-180.5_f32).to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, vec![]);

        let dart = DigiDart::from_transport(mock);
        assert_eq!(dart.hv().shutdown_mode().await.unwrap(), ShutdownMode::Ttl);
        assert_eq!(
            dart.hv().shutdown_mode().await.unwrap(),
            ShutdownMode::Ortec
        );
        assert_eq!(
            dart.hv().shutdown_mode().await.unwrap(),
            ShutdownMode::Smart1
        );
        assert_eq!(
            dart.hv().shutdown_mode().await.unwrap(),
            ShutdownMode::Unknown(7)
        );
        assert!(dart.hv().shutdown_active().await.unwrap());
        dart.hv()
            .set_shutdown_mode(ShutdownMode::Ttl)
            .await
            .unwrap();
        dart.hv()
            .set_shutdown_mode(ShutdownMode::Ortec)
            .await
            .unwrap();
        dart.hv()
            .set_shutdown_mode(ShutdownMode::Smart1)
            .await
            .unwrap();
        assert!(matches!(
            dart.hv().set_shutdown_index(70_000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart.hv().set_shutdown_index(2).await.unwrap();
        assert_eq!(
            dart.hv().list_shutdown_modes().await.unwrap(),
            "SHUT TTL ORT SMA"
        );
        assert!((dart.hv().shutdown_temperature().await.unwrap() + 180.5).abs() < 1e-5);
        assert!(matches!(
            dart.hv().set_shutdown_temperature(f32::NAN).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart.hv().set_shutdown_temperature(-175.0).await.unwrap();

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 5).opcode, opcodes::SET_SHUTDOWN_TTL);
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SET_SHUTDOWN_ORTEC);
        assert_eq!(exchange_at(&log, 7).opcode, opcodes::SET_SHUTDOWN_SMART);
        assert_eq!(exchange_at(&log, 8).opcode, opcodes::SET_SHUTDOWN);
        assert_eq!(exchange_at(&log, 8).payload, 2_u32.to_be_bytes().to_vec());
        // LIST_SHUTDOWN is remote opcode 0x0394 with 32 B payload (34 B total) on BOTH transports
        assert_eq!(exchange_at(&log, 9).opcode, opcodes::LIST_SHUTDOWN);
        assert_eq!(exchange_at(&log, 9).expected_rx_payload_len, 32);
        assert_eq!(
            exchange_at(&log, 10).opcode,
            opcodes::SHOW_SHUTDOWN_TEMPERATURE
        );
        assert_eq!(
            exchange_at(&log, 11).opcode,
            opcodes::SET_SHUTDOWN_TEMPERATURE
        );
        assert_eq!(
            exchange_at(&log, 11).payload,
            (-175.0_f32).to_be_bytes().to_vec()
        );

        // Verify USB LIST_SHUTDOWN uses remote opcode 0x0394 with 32 B payload too.
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, padded_cstr("USB SHUT LIST", 32));
        let udart = DigiDart::from_transport(usb);
        assert_eq!(
            udart.hv().list_shutdown_modes().await.unwrap(),
            "USB SHUT LIST"
        );
        let ulog = uh.recorded_exchanges();
        assert_eq!(ulog.len(), 1);
        assert_eq!(exchange_at(&ulog, 0).opcode, opcodes::LIST_SHUTDOWN);
        assert_eq!(exchange_at(&ulog, 0).expected_rx_payload_len, 32);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn hv_types_serde_round_trip() {
        let reading = HvReading {
            status: 6,
            voltage: 2500,
        };
        assert_eq!(
            serde_json::from_str::<HvReading>(&serde_json::to_string(&reading).unwrap()).unwrap(),
            reading
        );
        let limits = HvLimits {
            max_volts: 1500,
            min_volts: 0,
        };
        assert_eq!(
            serde_json::from_str::<HvLimits>(&serde_json::to_string(&limits).unwrap()).unwrap(),
            limits
        );
        for pol in [Polarity::Positive, Polarity::Negative] {
            assert_eq!(
                serde_json::from_str::<Polarity>(&serde_json::to_string(&pol).unwrap()).unwrap(),
                pol
            );
        }
        for mode in [
            ShutdownMode::Ttl,
            ShutdownMode::Ortec,
            ShutdownMode::Smart1,
            ShutdownMode::Unknown(9),
        ] {
            assert_eq!(
                serde_json::from_str::<ShutdownMode>(&serde_json::to_string(&mode).unwrap())
                    .unwrap(),
                mode
            );
        }
        let info = SmartDetectorInfo {
            dim_enabled: true,
            model: "M1".into(),
            present: true,
            recommended_voltage: "3000".into(),
            serial_number: "S1".into(),
            state_of_health: StateOfHealth::from_raw(0),
            temperature_c: -185.0,
            version: "1.0".into(),
        };
        assert_eq!(
            serde_json::from_str::<SmartDetectorInfo>(&serde_json::to_string(&info).unwrap())
                .unwrap(),
            info
        );
    }

    #[tokio::test]
    async fn hv_voltages_limits_and_bounds_validation() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, vec![]); // SET_HV
        let mut target_rx = 2000_u32.to_be_bytes().to_vec();
        target_rx.extend_from_slice(&0b011_u32.to_be_bytes()); // neg, normal, disabled
        handle.push_exchange_raw(0, 0, target_rx);
        let mut actual_rx = 1998_u32.to_be_bytes().to_vec();
        actual_rx.extend_from_slice(&0b101_u32.to_be_bytes()); // neg, overloaded, enabled
        handle.push_exchange_raw(0, 0, actual_rx);
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // SHOW_NAI = false
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // SHOW_NAI = true

        let dart = DigiDart::from_transport(mock);
        assert!(matches!(
            dart.hv().set_target_voltage(5001).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart.hv().set_target_voltage(2000).await.unwrap();

        let target = dart.hv().target_voltage().await.unwrap();
        assert_eq!(target.voltage, 2000);
        assert!(target.negative_polarity());
        assert!(!target.overloaded());
        assert!(!target.enabled());

        let actual = dart.hv().actual_voltage().await.unwrap();
        assert_eq!(actual.voltage, 1998);
        assert!(actual.negative_polarity());
        assert!(actual.overloaded());
        assert!(actual.enabled());

        assert_eq!(
            dart.hv().voltage_limits().await.unwrap(),
            HvLimits {
                max_volts: 5000,
                min_volts: 0,
            }
        );
        assert_eq!(
            dart.hv().voltage_limits().await.unwrap(),
            HvLimits {
                max_volts: 1500,
                min_volts: 0,
            }
        );

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 5);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SET_HV);
        assert_eq!(
            exchange_at(&log, 0).payload,
            2000_u32.to_be_bytes().to_vec()
        );
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SHOW_HV_TARGET);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_HV_ACTUAL);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_NAI);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::SHOW_NAI);
    }

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        let mut buf = vec![0_u8; len];
        let bytes = text.as_bytes();
        let copy_len = bytes.len().min(len);
        if let Some((dst, src)) = buf.get_mut(..copy_len).zip(bytes.get(..copy_len)) {
            dst.copy_from_slice(src);
        }
        buf
    }
}
