//! Ethernet `digiBASE-E` `MMCmd` framing codec, opcode constants, and low-level async wire
//! helpers.
//!
//! Defines opcodes, payload byte order, expected reply lengths, timeout overrides, and
//! [`RetryPolicy`] annotations for the TCP binary register/data protocol.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use tracing::trace;

use crate::error::{DigiBaseError, Result};
use crate::ethernet::registers::{
    HV_DAC_MAX, detector_temp_raw_to_celsius, hv_actual_raw_to_volts, pcb_temp_raw_to_celsius,
    ticks_10ms_to_duration, ticks_10ms_to_ticks_20ms,
};
use crate::transport::{
    DEFAULT_TCP_PORT, DISCOVERY_REPLY_LEN, EthernetTransport, parse_discovery_reply,
};
use crate::types::{AcquisitionMode, RetryPolicy};

// --- MMCmd framing & reply length constants (§3.2 & §3.3) ---

/// Size in bytes of the big-endian `MMCmd` TCP request header (`_tagCmdStruct`).
pub const MMCMD_HEADER_LEN: usize = 6;

/// Exact TCP reply length for 16-bit register access (`600` `ReadReg` / `601` `SetReg`: `26` B = `0x1A`).
pub const REG_U16_REPLY_LEN: usize = 26;

/// Exact TCP reply length for 32-bit register access (`602` `ReadRegL` / `603` `SetRegL`: `24` B = `0x18`).
pub const REG_U32_REPLY_LEN: usize = 24;

/// Exact TCP reply length for 24-byte (`0x18`) telemetry/status responses (`0x0076`, `0x0077`, `0x0093`, `0x00FC`).
pub const TELEMETRY_24B_REPLY_LEN: usize = 24;

/// Exact TCP reply length for `SHOW_VERSION` (`0x009E`: `2` status bytes + `32`-byte string = `34` B).
pub const VERSION_REPLY_LEN: usize = 34;

/// Default TCP reply length for `DDQueryStringS` (`0x0067`: `2` status bytes + `126`-byte string = `128` B).
pub const FLASH_QUERY_REPLY_LEN: usize = 128;

/// Receive timeout override (`20 s`) required for FPGA recovery (`0x2713`).
pub const FPGA_RECOVERY_TIMEOUT: Duration = Duration::from_secs(20);

// --- Typed MMCmd opcode constants (§3.3) ---

/// `0x002C` (44): Stage persistent app-data / flash parameter key-value pair (`DACmdS2` / `SaveParamToFlash`).
pub const CMD_STAGE_FLASH_PARAM: u16 = 0x002C;
/// `0x003B` (59): Set HV output DAC (`SetHV`).
pub const CMD_SET_HV: u16 = 0x003B;
/// `0x0067` (103): Query persistent app-data / flash string (`DDQueryStringS`).
pub const CMD_QUERY_FLASH_PARAM: u16 = 0x0067;
/// `0x0076` (118): Query HV enabled state (`GetHVEnb`).
pub const CMD_GET_HV_ENABLED: u16 = 0x0076;
/// `0x0077` (119): Query actual HV ADC reading (`GetHV`).
pub const CMD_GET_HV_ACTUAL: u16 = 0x0077;
/// `0x0093` (147): Query live/real counters and status flags (`ShowStat` / `DDQuery3Int`).
pub const CMD_SHOW_STATUS: u16 = 0x0093;
/// `0x0097` (151): Query sample threshold (`SHOW_THRESHOLD_SAMPLE` / `DDQuery2Int`).
pub const CMD_SHOW_THRESHOLD_SAMPLE: u16 = 0x0097;
/// `0x009E` (158): Query firmware version string (`SHOW_VERSION` / `DDQueryString0`).
pub const CMD_SHOW_VERSION: u16 = 0x009E;
/// `0x00BB` (187): Bulk data readout for PHA spectrum, `InSight` waveform, and List FIFO (`MMGetData`).
pub const CMD_MM_GET_DATA: u16 = 0x00BB;
/// `0x00FC` (252): Query detector temperature ADC reading (`GetDetTemperature`).
pub const CMD_GET_DET_TEMP: u16 = 0x00FC;
/// `0x01F4` (500): Query PCB temperature sensor reading (`GetPCBTemp`).
pub const CMD_GET_PCB_TEMP: u16 = 0x01F4;
/// `0x0258` (600): Read 16-bit FPGA register (`ReadReg`).
pub const CMD_READ_REG: u16 = 600;
/// `0x0259` (601): Write 16-bit FPGA register (`SetReg`).
pub const CMD_SET_REG: u16 = 601;
/// `0x025A` (602): Read 32-bit FPGA register (`ReadRegL`).
pub const CMD_READ_REG_L: u16 = 602;
/// `0x025B` (603): Write 32-bit FPGA register (`SetRegL`).
pub const CMD_SET_REG_L: u16 = 603;
/// `0x2713` (10003): Reload/recover damaged FPGA (`20 s` timeout override).
pub const CMD_FPGA_RECOVERY: u16 = 0x2713;
/// `0x2714` (10004): Query 104-byte device-info block over TCP (`GetDeviceInfo`).
pub const CMD_GET_DEVICE_INFO: u16 = 0x2714;
/// `0x2AFA` (11002): Check FPGA integrity/health (`0` = healthy, non-zero = damaged).
pub const CMD_CHECK_FPGA_STATUS: u16 = 0x2AFA;
/// `0x2AFB` (11003): Commit/flush staged `0x002C` parameters to non-volatile flash.
pub const CMD_COMMIT_FLASH: u16 = 0x2AFB;
/// `0x2AFD` (11005): Reset application data stored in flash (`ResetAppData`).
pub const CMD_RESET_APP_DATA: u16 = 0x2AFD;

// --- Wire response structs ---

/// Device identification block returned by TCP `MMCmd(0x2714)` (`104` bytes, identical layout to
/// UDP port `25122` discovery replies).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EthernetDeviceInfo {
    /// 6-byte IEEE Ethernet MAC address extracted from bytes `26..32`.
    pub mac_address: [u8; 6],
    /// NUL-terminated ASCII device name extracted from bytes `10..26` (for example, `"DIGIBASEE"`).
    pub name: String,
    /// Complete raw 104-byte (`0x68`) device-info response payload.
    pub raw_response: Vec<u8>,
}

impl EthernetDeviceInfo {
    /// Parses a 104-byte (`0x68`) device-info reply received via TCP `0x2714` or UDP `25122`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Protocol`] if `packet.len() != 104`.
    pub fn from_reply_bytes(packet: &[u8]) -> Result<Self> {
        let parsed =
            parse_discovery_reply(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_TCP_PORT, packet)?;
        Ok(Self {
            mac_address: parsed.mac_address,
            name: parsed.name,
            raw_response: parsed.raw_response,
        })
    }

    /// Formats [`Self::mac_address`] as a colon-separated lowercase hexadecimal string.
    #[must_use]
    pub fn mac_string(&self) -> String {
        let [oct0, oct1, oct2, oct3, oct4, oct5] = self.mac_address;
        format!("{oct0:02x}:{oct1:02x}:{oct2:02x}:{oct3:02x}:{oct4:02x}:{oct5:02x}")
    }
}

/// Decoded snapshot returned by `ShowStat` (`MMCmd(0x0093)` -> `DDQuery3Int`, 24-byte reply).
///
/// Matches `docs/architecture/digibase-protocol.md` §3.3:
/// - `rx[2..6]`: little-endian `u32` live time in **10 ms ticks** (`>> 1` for 20 ms ticks)
/// - `rx[6..10]`: little-endian `u32` real time in **10 ms ticks** (`>> 1` for 20 ms ticks)
/// - `rx[10..14]`: little-endian `u32` status word whose upper 16 bits (`>> 16`) carry
///   `b0` active, `b1` HV enabled, `b2` `InSight` mode, `b3` List mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EthernetRawStatus {
    /// Elapsed live time in hardware 10 ms ticks (`rx[2..6]` LE `u32`).
    pub live_time_ticks_10ms: u32,
    /// Elapsed real (true) time in hardware 10 ms ticks (`rx[6..10]` LE `u32`).
    pub real_time_ticks_10ms: u32,
    /// Raw 32-bit status word (`rx[10..14]` LE `u32`; flags reside in upper 16 bits `>> 16`).
    pub status_word: u32,
}

impl EthernetRawStatus {
    /// Derives the active [`AcquisitionMode`] from status flags:
    /// checks `insight_mode` (bit `2`) before `list_mode` (bit `3`), defaulting to PHA.
    #[must_use]
    pub const fn acquisition_mode(self) -> AcquisitionMode {
        if self.insight_mode() {
            AcquisitionMode::Sample
        } else if self.list_mode() {
            AcquisitionMode::List
        } else {
            AcquisitionMode::Pha
        }
    }

    /// `true` when acquisition is currently active (`flags() & 0x0001`).
    #[must_use]
    pub const fn active(self) -> bool {
        (self.flags() & 0x0001) != 0
    }

    /// Upper 16-bit status flags word `(status_word >> 16) as u16`.
    #[must_use]
    pub const fn flags(self) -> u16 {
        (self.status_word >> 16) as u16
    }

    /// `true` when high voltage is currently enabled (`flags() & 0x0002`).
    #[must_use]
    pub const fn hv_enabled(self) -> bool {
        (self.flags() & 0x0002) != 0
    }

    /// `true` when `InSight` / Sample mode is selected (`flags() & 0x0004`).
    #[must_use]
    pub const fn insight_mode(self) -> bool {
        (self.flags() & 0x0004) != 0
    }

    /// `true` when List Mode is selected (`flags() & 0x0008`).
    #[must_use]
    pub const fn list_mode(self) -> bool {
        (self.flags() & 0x0008) != 0
    }

    /// Returns elapsed live time as a [`Duration`].
    #[must_use]
    pub const fn live_time(self) -> Duration {
        ticks_10ms_to_duration(self.live_time_ticks_10ms)
    }

    /// Returns elapsed live time in CONNECTIONS-32 20 ms ticks (`live_time_ticks_10ms >> 1`).
    #[must_use]
    pub const fn live_time_ticks_20ms(self) -> u32 {
        ticks_10ms_to_ticks_20ms(self.live_time_ticks_10ms)
    }

    /// Returns elapsed real (true) time as a [`Duration`].
    #[must_use]
    pub const fn real_time(self) -> Duration {
        ticks_10ms_to_duration(self.real_time_ticks_10ms)
    }

    /// Returns elapsed real time in CONNECTIONS-32 20 ms ticks (`real_time_ticks_10ms >> 1`).
    #[must_use]
    pub const fn real_time_ticks_20ms(self) -> u32 {
        ticks_10ms_to_ticks_20ms(self.real_time_ticks_10ms)
    }
}

// --- Header codec ---

/// Encodes a 6-byte big-endian `MMCmd` request header `[wCmdID_be, wOutLen_be, wRespLen_be]`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `payload_len` or `expected_rx_len` exceeds `u16::MAX`.
pub fn encode_mm_cmd_header(
    cmd_id: u16,
    payload_len: usize,
    expected_rx_len: usize,
) -> Result<[u8; MMCMD_HEADER_LEN]> {
    let out_len = u16::try_from(payload_len).map_err(|err| {
        DigiBaseError::invalid_parameter(
            "payload",
            format!("MMCmd payload length {payload_len} exceeds u16::MAX: {err}"),
        )
    })?;
    let rx_len = u16::try_from(expected_rx_len).map_err(|err| {
        DigiBaseError::invalid_parameter(
            "expected_rx_len",
            format!("MMCmd expected reply length {expected_rx_len} exceeds u16::MAX: {err}"),
        )
    })?;

    let mut header = [0_u8; MMCMD_HEADER_LEN];
    header[0..2].copy_from_slice(&cmd_id.to_be_bytes());
    header[2..4].copy_from_slice(&out_len.to_be_bytes());
    header[4..6].copy_from_slice(&rx_len.to_be_bytes());
    Ok(header)
}

/// Decodes a 6-byte big-endian `MMCmd` header into `(cmd_id, payload_len, expected_rx_len)`.
///
/// # Errors
/// Returns [`DigiBaseError::Protocol`] if `bytes.len() != 6`.
pub fn decode_mm_cmd_header(bytes: &[u8]) -> Result<(u16, u16, u16)> {
    let Ok([b0, b1, b2, b3, b4, b5]) = <[u8; MMCMD_HEADER_LEN]>::try_from(bytes) else {
        return Err(DigiBaseError::Protocol(format!(
            "expected {MMCMD_HEADER_LEN}-byte MMCmd header, got {} bytes",
            bytes.len()
        )));
    };
    let cmd_id = u16::from_be_bytes([b0, b1]);
    let out_len = u16::from_be_bytes([b2, b3]);
    let rx_len = u16::from_be_bytes([b4, b5]);
    Ok((cmd_id, out_len, rx_len))
}

// --- Internal validation helpers ---

fn check_reply_len(op_name: &str, rx: &[u8], expected: usize) -> Result<()> {
    if rx.len() != expected {
        return Err(DigiBaseError::Protocol(format!(
            "{op_name} expected {expected}-byte reply, got {} bytes",
            rx.len()
        )));
    }
    Ok(())
}

fn check_status_bytes(rx: &[u8]) -> Result<()> {
    let [macro_code, micro_code, ..] = *rx else {
        return Err(DigiBaseError::Protocol(format!(
            "reply too short for ORTEC status header: {} bytes",
            rx.len()
        )));
    };
    if macro_code != 0 {
        return Err(DigiBaseError::CommandRejected {
            macro_code,
            micro_code,
        });
    }
    Ok(())
}

fn decode_c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(bytes.get(..end).unwrap_or(bytes)).into_owned()
}

fn read_u16_le(rx: &[u8], offset: usize, op_name: &str) -> Result<u16> {
    let slice = rx.get(offset..offset.saturating_add(2)).ok_or_else(|| {
        DigiBaseError::Protocol(format!("{op_name} reply truncated at offset {offset}"))
    })?;
    let arr = <[u8; 2]>::try_from(slice)
        .map_err(|err| DigiBaseError::Protocol(format!("{op_name} u16 decode failed: {err}")))?;
    Ok(u16::from_le_bytes(arr))
}

fn read_u32_le(rx: &[u8], offset: usize, op_name: &str) -> Result<u32> {
    let slice = rx.get(offset..offset.saturating_add(4)).ok_or_else(|| {
        DigiBaseError::Protocol(format!("{op_name} reply truncated at offset {offset}"))
    })?;
    let arr = <[u8; 4]>::try_from(slice)
        .map_err(|err| DigiBaseError::Protocol(format!("{op_name} u32 decode failed: {err}")))?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u32_be(rx: &[u8], offset: usize, op_name: &str) -> Result<u32> {
    let slice = rx.get(offset..offset.saturating_add(4)).ok_or_else(|| {
        DigiBaseError::Protocol(format!("{op_name} reply truncated at offset {offset}"))
    })?;
    let arr = <[u8; 4]>::try_from(slice)
        .map_err(|err| DigiBaseError::Protocol(format!("{op_name} u32 decode failed: {err}")))?;
    Ok(u32::from_be_bytes(arr))
}

// --- Low-level async wire helpers ---

/// Reads a 16-bit FPGA register via `ReadReg` (`600` / `0x0258`).
///
/// Wire format: TX `[addr_be: u16]` (2 B), RX `26` B (`[err_mac, err_mic, val_le: u16, ...]`),
/// [`RetryPolicy::Idempotent`].
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_reg_u16<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    addr: u16,
) -> Result<u16> {
    let tx = addr.to_be_bytes();
    trace!(
        addr = format_args!("0x{addr:04X}"),
        "Ethernet ReadReg (600)"
    );
    let rx = transport
        .mm_cmd(
            CMD_READ_REG,
            &tx,
            REG_U16_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("ReadReg (600)", &rx, REG_U16_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    read_u16_le(&rx, 2, "ReadReg (600)")
}

/// Writes a 16-bit FPGA register via `SetReg` (`601` / `0x0259`).
///
/// Wire format: TX `[addr_be: u16, value_le: u16]` (4 B), RX `26` B (`[err_mac, err_mic, ...]`),
/// gated by caller-supplied `retry`.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn write_reg_u16<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    addr: u16,
    value: u16,
    retry: RetryPolicy,
) -> Result<()> {
    let mut tx = [0_u8; 4];
    tx[0..2].copy_from_slice(&addr.to_be_bytes());
    tx[2..4].copy_from_slice(&value.to_le_bytes());
    trace!(
        addr = format_args!("0x{addr:04X}"),
        value = format_args!("0x{value:04X}"),
        ?retry,
        "Ethernet SetReg (601)"
    );
    let rx = transport
        .mm_cmd(CMD_SET_REG, &tx, REG_U16_REPLY_LEN, retry, None)
        .await?;
    check_reply_len("SetReg (601)", &rx, REG_U16_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    Ok(())
}

/// Reads a 32-bit FPGA register via `ReadRegL` (`602` / `0x025A`).
///
/// Wire format: TX `[addr_be: u16]` (2 B), RX `24` B (`[err_mac, err_mic, val_le: u32, ...]`),
/// [`RetryPolicy::Idempotent`].
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_reg_u32<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    addr: u16,
) -> Result<u32> {
    let tx = addr.to_be_bytes();
    trace!(
        addr = format_args!("0x{addr:04X}"),
        "Ethernet ReadRegL (602)"
    );
    let rx = transport
        .mm_cmd(
            CMD_READ_REG_L,
            &tx,
            REG_U32_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("ReadRegL (602)", &rx, REG_U32_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    read_u32_le(&rx, 2, "ReadRegL (602)")
}

/// Writes a 32-bit FPGA register via `SetRegL` (`603` / `0x025B`).
///
/// Wire format: TX `[addr_be: u16, value_le: u32]` (6 B), RX `24` B (`[err_mac, err_mic, ...]`),
/// gated by caller-supplied `retry`.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn write_reg_u32<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    addr: u16,
    value: u32,
    retry: RetryPolicy,
) -> Result<()> {
    let mut tx = [0_u8; 6];
    tx[0..2].copy_from_slice(&addr.to_be_bytes());
    tx[2..6].copy_from_slice(&value.to_le_bytes());
    trace!(
        addr = format_args!("0x{addr:04X}"),
        value = format_args!("0x{value:08X}"),
        ?retry,
        "Ethernet SetRegL (603)"
    );
    let rx = transport
        .mm_cmd(CMD_SET_REG_L, &tx, REG_U32_REPLY_LEN, retry, None)
        .await?;
    check_reply_len("SetRegL (603)", &rx, REG_U32_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    Ok(())
}

/// Queries the 104-byte device-info block over TCP via `MMCmd(0x2714)` (`RetryPolicy::Idempotent`).
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn query_device_info_tcp<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<EthernetDeviceInfo> {
    trace!("Ethernet GetDeviceInfo (0x2714)");
    let rx = transport
        .mm_cmd(
            CMD_GET_DEVICE_INFO,
            &[],
            DISCOVERY_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    EthernetDeviceInfo::from_reply_bytes(&rx)
}

/// Writes the 10-bit HV output DAC via `SetHV` (`0x003B`, [`RetryPolicy::NonIdempotent`]).
///
/// Wire format: TX `[dac_be: u16]` (2 B), RX `2` B `[err_mac, err_mic]`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `dac > 0x03FF`, or transport / protocol /
/// [`DigiBaseError::CommandRejected`] errors.
pub async fn set_hv_dac<T: EthernetTransport + ?Sized>(transport: &mut T, dac: u16) -> Result<()> {
    if dac > HV_DAC_MAX {
        return Err(DigiBaseError::invalid_parameter(
            "dac",
            format!("must be <= 0x{HV_DAC_MAX:03X} ({HV_DAC_MAX}), got {dac}"),
        ));
    }
    let tx = dac.to_be_bytes();
    trace!(dac, "Ethernet SetHV (0x003B)");
    let rx = transport
        .mm_cmd(CMD_SET_HV, &tx, 2, RetryPolicy::NonIdempotent, None)
        .await?;
    check_reply_len("SetHV (0x003B)", &rx, 2)?;
    check_status_bytes(&rx)?;
    Ok(())
}

/// Queries whether high voltage is currently enabled via `GetHVEnb` (`0x0076`,
/// [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `24` B; `rx[2..6]` as `u32 != 0` indicates HV is enabled.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_hv_enabled_raw<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<bool> {
    trace!("Ethernet GetHVEnb (0x0076)");
    let rx = transport
        .mm_cmd(
            CMD_GET_HV_ENABLED,
            &[],
            TELEMETRY_24B_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("GetHVEnb (0x0076)", &rx, TELEMETRY_24B_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    let flag = read_u32_be(&rx, 2, "GetHVEnb (0x0076)")?;
    Ok(flag != 0)
}

/// Reads the measured actual high voltage in volts via `GetHV` (`0x0077`,
/// [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `24` B; `raw = u32::from_be_bytes(rx[2..6])`,
/// `volts = raw as f64 * 1.5444`.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_hv_actual_volts<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<f64> {
    trace!("Ethernet GetHV (0x0077)");
    let rx = transport
        .mm_cmd(
            CMD_GET_HV_ACTUAL,
            &[],
            TELEMETRY_24B_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("GetHV (0x0077)", &rx, TELEMETRY_24B_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    let raw = read_u32_be(&rx, 2, "GetHV (0x0077)")?;
    Ok(hv_actual_raw_to_volts(raw))
}

/// Reads the detector temperature in degrees Celsius via `GetDetTemperature` (`0x00FC`,
/// [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `24` B; `raw = u32::from_be_bytes(rx[2..6])`, converted via
/// [`detector_temp_raw_to_celsius`].
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_det_temperature_c<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<f64> {
    trace!("Ethernet GetDetTemperature (0x00FC)");
    let rx = transport
        .mm_cmd(
            CMD_GET_DET_TEMP,
            &[],
            TELEMETRY_24B_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("GetDetTemperature (0x00FC)", &rx, TELEMETRY_24B_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    let raw = read_u32_be(&rx, 2, "GetDetTemperature (0x00FC)")?;
    Ok(detector_temp_raw_to_celsius(raw))
}

/// Reads the PCB temperature in degrees Celsius via `GetPCBTemp` (`0x01F4`,
/// [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `2` B raw little-endian `u16` (no ORTEC status prefix bytes),
/// converted via [`pcb_temp_raw_to_celsius`].
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn read_pcb_temperature_c<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<f64> {
    trace!("Ethernet GetPCBTemp (0x01F4)");
    let rx = transport
        .mm_cmd(CMD_GET_PCB_TEMP, &[], 2, RetryPolicy::Idempotent, None)
        .await?;
    check_reply_len("GetPCBTemp (0x01F4)", &rx, 2)?;
    let raw = read_u16_le(&rx, 0, "GetPCBTemp (0x01F4)")?;
    Ok(pcb_temp_raw_to_celsius(raw))
}

/// Reads the raw acquisition status block via `ShowStat` (`0x0093`, [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `24` B (`[err_mac, err_mic, lt_le, rt_le, status_le, ...]`).
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_show_status_raw<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<EthernetRawStatus> {
    trace!("Ethernet ShowStat (0x0093)");
    let rx = transport
        .mm_cmd(
            CMD_SHOW_STATUS,
            &[],
            TELEMETRY_24B_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("ShowStat (0x0093)", &rx, TELEMETRY_24B_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    Ok(EthernetRawStatus {
        live_time_ticks_10ms: read_u32_le(&rx, 2, "ShowStat (0x0093)")?,
        real_time_ticks_10ms: read_u32_le(&rx, 6, "ShowStat (0x0093)")?,
        status_word: read_u32_le(&rx, 10, "ShowStat (0x0093)")?,
    })
}

/// Reads the firmware version string via `SHOW_VERSION` (`0x009E`, [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `0` B, RX `34` B (`0x22`: `[err_mac, err_mic, str[32]]`).
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_version_string<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<String> {
    trace!("Ethernet ShowVersion (0x009E)");
    let rx = transport
        .mm_cmd(
            CMD_SHOW_VERSION,
            &[],
            VERSION_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("ShowVersion (0x009E)", &rx, VERSION_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    let body = rx.get(2..).ok_or_else(|| {
        DigiBaseError::Protocol("ShowVersion (0x009E) reply truncated".to_owned())
    })?;
    Ok(decode_c_string(body))
}

/// Stages a persistent flash/application-data key-value pair via `DACmdS2` (`0x002C`,
/// [`RetryPolicy::NonIdempotent`]).
///
/// Wire format: TX `key\0` + `value\0`, RX `2` B `[err_mac, err_mic]`. Call [`commit_flash`]
/// (`0x2AFB`) to flush staged parameters to non-volatile flash.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `key` is empty or either `key`/`value` contains an
/// interior NUL byte, or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn stage_flash_param<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    key: &str,
    value: &str,
) -> Result<()> {
    if key.is_empty() || key.as_bytes().contains(&0) {
        return Err(DigiBaseError::invalid_parameter(
            "key",
            "flash parameter key must be non-empty and contain no NUL bytes",
        ));
    }
    if value.as_bytes().contains(&0) {
        return Err(DigiBaseError::invalid_parameter(
            "value",
            "flash parameter value must not contain NUL bytes",
        ));
    }
    let mut tx = Vec::with_capacity(key.len().saturating_add(value.len()).saturating_add(2));
    tx.extend_from_slice(key.as_bytes());
    tx.push(0);
    tx.extend_from_slice(value.as_bytes());
    tx.push(0);

    trace!(key, "Ethernet StageFlashParam (0x002C)");
    let rx = transport
        .mm_cmd(
            CMD_STAGE_FLASH_PARAM,
            &tx,
            2,
            RetryPolicy::NonIdempotent,
            None,
        )
        .await?;
    check_reply_len("StageFlashParam (0x002C)", &rx, 2)?;
    check_status_bytes(&rx)?;
    Ok(())
}

/// Queries a persistent flash/application-data string by key via `DDQueryStringS` (`0x0067`,
/// [`RetryPolicy::Idempotent`]).
///
/// Wire format: TX `key\0`, RX `128` B (`0x80`: `[err_mac, err_mic, value\0...]`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `key` is empty or contains an interior NUL byte, or
/// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn query_flash_param<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    key: &str,
) -> Result<String> {
    if key.is_empty() || key.as_bytes().contains(&0) {
        return Err(DigiBaseError::invalid_parameter(
            "key",
            "flash parameter key must be non-empty and contain no NUL bytes",
        ));
    }
    let mut tx = Vec::with_capacity(key.len().saturating_add(1));
    tx.extend_from_slice(key.as_bytes());
    tx.push(0);

    trace!(key, "Ethernet QueryFlashParam (0x0067)");
    let rx = transport
        .mm_cmd(
            CMD_QUERY_FLASH_PARAM,
            &tx,
            FLASH_QUERY_REPLY_LEN,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    check_reply_len("QueryFlashParam (0x0067)", &rx, FLASH_QUERY_REPLY_LEN)?;
    check_status_bytes(&rx)?;
    let body = rx.get(2..).ok_or_else(|| {
        DigiBaseError::Protocol("QueryFlashParam (0x0067) reply truncated".to_owned())
    })?;
    Ok(decode_c_string(body))
}

/// Checks FPGA integrity/health via `MMCmd(0x2AFA)` (`RetryPolicy::Idempotent`).
///
/// Wire format: TX `0` B, RX `1` B. Returns `0` when healthy and non-zero if the FPGA image is
/// damaged and requires [`recover_fpga`] (`0x2713`).
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn check_fpga_status<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<u16> {
    trace!("Ethernet CheckFpgaStatus (0x2AFA)");
    let rx = transport
        .mm_cmd(CMD_CHECK_FPGA_STATUS, &[], 1, RetryPolicy::Idempotent, None)
        .await?;
    check_reply_len("CheckFpgaStatus (0x2AFA)", &rx, 1)?;
    let byte = rx.first().copied().ok_or_else(|| {
        DigiBaseError::Protocol("CheckFpgaStatus (0x2AFA) empty reply".to_owned())
    })?;
    Ok(u16::from(byte))
}

/// Reloads/recovers the FPGA via `MMCmd(0x2713)` (`RetryPolicy::NonIdempotent`) with a
/// **20-second** receive timeout override (`FPGA_RECOVERY_TIMEOUT`).
///
/// Wire format: TX `0` B, RX `1` B.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Timeout`], or [`DigiBaseError::Protocol`] errors.
pub async fn recover_fpga<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<()> {
    trace!(timeout = ?FPGA_RECOVERY_TIMEOUT, "Ethernet RecoverFpga (0x2713)");
    let rx = transport
        .mm_cmd(
            CMD_FPGA_RECOVERY,
            &[],
            1,
            RetryPolicy::NonIdempotent,
            Some(FPGA_RECOVERY_TIMEOUT),
        )
        .await?;
    check_reply_len("RecoverFpga (0x2713)", &rx, 1)?;
    Ok(())
}

/// Commits/flushes previously staged `0x002C` parameters to non-volatile flash via
/// `MMCmd(0x2AFB)` (`RetryPolicy::NonIdempotent`).
///
/// Wire format: TX `0` B, RX `1` B.
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn commit_flash<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<()> {
    trace!("Ethernet CommitFlash (0x2AFB)");
    let rx = transport
        .mm_cmd(CMD_COMMIT_FLASH, &[], 1, RetryPolicy::NonIdempotent, None)
        .await?;
    check_reply_len("CommitFlash (0x2AFB)", &rx, 1)?;
    Ok(())
}

/// Resets application data stored in flash via `ResetAppData` (`0x2AFD`,
/// [`RetryPolicy::NonIdempotent`]).
///
/// Wire format: TX `0` B, RX `1` B.
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn reset_app_data<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<()> {
    trace!("Ethernet ResetAppData (0x2AFD)");
    let rx = transport
        .mm_cmd(CMD_RESET_APP_DATA, &[], 1, RetryPolicy::NonIdempotent, None)
        .await?;
    check_reply_len("ResetAppData (0x2AFD)", &rx, 1)?;
    Ok(())
}

/// Sends a zero-argument firmware passthrough command (`DDCmd0`).
///
/// Wire format: TX `0` B, RX `2` B `[err_mac, err_mic]`. Returns the raw `(err_mac, err_mic)`
/// status pair so callers can map non-zero macro codes into [`DigiBaseError::CommandRejected`] or
/// inspect the raw status bytes directly.
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn dd_cmd0<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    cmd_id: u16,
    retry: RetryPolicy,
) -> Result<(u8, u8)> {
    trace!(
        cmd_id = format_args!("0x{cmd_id:04X}"),
        ?retry,
        "Ethernet DDCmd0"
    );
    let rx = transport.mm_cmd(cmd_id, &[], 2, retry, None).await?;
    check_reply_len("DDCmd0", &rx, 2)?;
    let [mac_code, mic_code] = *rx.as_slice() else {
        return Err(DigiBaseError::Protocol(
            "DDCmd0 expected 2 bytes".to_owned(),
        ));
    };
    Ok((mac_code, mic_code))
}

/// Sends a one-argument firmware passthrough command (`DDCmd1`).
///
/// Wire format: TX `[arg0_be: u32]` (4 B), RX `2` B `[err_mac, err_mic]`.
///
/// # Errors
/// Returns transport or [`DigiBaseError::Protocol`] errors.
pub async fn dd_cmd1<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    cmd_id: u16,
    arg0: u32,
    retry: RetryPolicy,
) -> Result<(u8, u8)> {
    let tx = arg0.to_be_bytes();
    trace!(
        cmd_id = format_args!("0x{cmd_id:04X}"),
        arg0,
        ?retry,
        "Ethernet DDCmd1"
    );
    let rx = transport.mm_cmd(cmd_id, &tx, 2, retry, None).await?;
    check_reply_len("DDCmd1", &rx, 2)?;
    let [mac_code, mic_code] = *rx.as_slice() else {
        return Err(DigiBaseError::Protocol(
            "DDCmd1 expected 2 bytes".to_owned(),
        ));
    };
    Ok((mac_code, mic_code))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::transport::{BoxFuture, MockEthernetTransport};

    struct ScriptedTransport {
        replies: VecDeque<Vec<u8>>,
    }

    impl ScriptedTransport {
        fn new(replies: Vec<Vec<u8>>) -> Self {
            Self {
                replies: replies.into(),
            }
        }
    }

    impl EthernetTransport for ScriptedTransport {
        fn mm_cmd<'transport>(
            &'transport mut self,
            _cmd_id: u16,
            _payload: &'transport [u8],
            _expected_rx_len: usize,
            _retry: RetryPolicy,
            _timeout_override: Option<Duration>,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            let reply = self.replies.pop_front().unwrap_or_default();
            Box::pin(async move { Ok(reply) })
        }

        fn peer_description(&self) -> String {
            "scripted".to_owned()
        }
    }

    #[test]
    fn mmcmd_header_encode_decode_round_trips_and_validates() {
        let hdr = encode_mm_cmd_header(CMD_READ_REG, 2, REG_U16_REPLY_LEN).unwrap();
        assert_eq!(hdr, [0x02, 0x58, 0x00, 0x02, 0x00, 0x1A]);
        assert_eq!(decode_mm_cmd_header(&hdr).unwrap(), (600, 2, 26));

        let hdr_l = encode_mm_cmd_header(CMD_SET_REG_L, 6, REG_U32_REPLY_LEN).unwrap();
        assert_eq!(hdr_l, [0x02, 0x5B, 0x00, 0x06, 0x00, 0x18]);
        assert_eq!(decode_mm_cmd_header(&hdr_l).unwrap(), (603, 6, 24));

        drop(encode_mm_cmd_header(0x00BB, usize::from(u16::MAX) + 1, 4).unwrap_err());
        drop(encode_mm_cmd_header(0x00BB, 6, usize::from(u16::MAX) + 1).unwrap_err());
        assert!(matches!(
            decode_mm_cmd_header(&[0; 5]),
            Err(DigiBaseError::Protocol(_))
        ));
        assert!(matches!(
            decode_mm_cmd_header(&[0; 7]),
            Err(DigiBaseError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn register_read_write_golden_wire_bytes_and_mixed_endianness() {
        let mut mock = MockEthernetTransport::new();

        // ReadReg (600): addr BE, val LE, 26 B RX, Idempotent.
        let conv = read_reg_u16(&mut mock, 0x3100).await.unwrap();
        assert_eq!(conv, 0x0004);
        let ex0 = mock.exchanges().first().unwrap();
        assert_eq!(ex0.cmd_id, 600);
        assert_eq!(ex0.payload, vec![0x31, 0x00]);
        assert_eq!(ex0.expected_rx_len, 26);
        assert_eq!(ex0.retry, RetryPolicy::Idempotent);
        assert_eq!(ex0.timeout_override, None);

        // SetReg (601): [addr_be, val_le], 26 B RX, caller RetryPolicy preserved.
        write_reg_u16(&mut mock, 0x3114, 0x0123, RetryPolicy::NonIdempotent)
            .await
            .unwrap();
        let ex1 = mock.exchanges().get(1).unwrap();
        assert_eq!(ex1.cmd_id, 601);
        assert_eq!(ex1.payload, vec![0x31, 0x14, 0x23, 0x01]);
        assert_eq!(ex1.expected_rx_len, 26);
        assert_eq!(ex1.retry, RetryPolicy::NonIdempotent);
        assert_eq!(read_reg_u16(&mut mock, 0x3114).await.unwrap(), 0x0123);

        // ReadRegL (602): addr BE, val LE u32, 24 B RX, Idempotent.
        let fg = read_reg_u32(&mut mock, 0x3106).await.unwrap();
        assert_eq!(fg, 0x0042_12C0);
        let ex3 = mock.exchanges().get(3).unwrap();
        assert_eq!(ex3.cmd_id, 602);
        assert_eq!(ex3.payload, vec![0x31, 0x06]);
        assert_eq!(ex3.expected_rx_len, 24);
        assert_eq!(ex3.retry, RetryPolicy::Idempotent);

        // SetRegL (603): [addr_be, val_le: u32], 24 B RX.
        write_reg_u32(&mut mock, 0x3202, 0x1234_5678, RetryPolicy::NonIdempotent)
            .await
            .unwrap();
        let ex4 = mock.exchanges().get(4).unwrap();
        assert_eq!(ex4.cmd_id, 603);
        assert_eq!(ex4.payload, vec![0x32, 0x02, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!(ex4.expected_rx_len, 24);
        assert_eq!(ex4.retry, RetryPolicy::NonIdempotent);
        assert_eq!(read_reg_u32(&mut mock, 0x3202).await.unwrap(), 0x1234_5678);
    }

    #[tokio::test]
    async fn hv_telemetry_status_and_version_wire_vectors() {
        let mut mock = MockEthernetTransport::new();
        mock.set_hv_actual_raw(400); // 400 * 1.5444 = 617.76 V
        mock.set_det_temp_raw(512); // -2.16582875 C
        mock.set_pcb_temp_raw(0x0C80); // 25.0 C
        mock.set_reg_u32(0x3218, 250); // 2500 ms live time (125 x 20ms)
        mock.set_reg_u32(0x321C, 300); // 3000 ms real time (150 x 20ms)
        mock.set_reg_u16(0x3000, 0x0009); // active (b0) + List mode (b3)
        mock.set_mac_address([0x00, 0x0A, 0x2D, 0xAB, 0xCD, 0xEF]);
        mock.set_device_name("DIGIBASEE");
        mock.set_version_string("DBAE-102");

        // SetHV (0x003B): BE u16 DAC, NonIdempotent.
        set_hv_dac(&mut mock, 0x01AB).await.unwrap();
        assert_eq!(mock.hv_dac(), 0x01AB);
        let ex = mock.exchanges().last().unwrap();
        assert_eq!(ex.cmd_id, 0x003B);
        assert_eq!(ex.payload, vec![0x01, 0xAB]);
        assert_eq!(ex.expected_rx_len, 2);
        assert_eq!(ex.retry, RetryPolicy::NonIdempotent);
        drop(set_hv_dac(&mut mock, 0x0400).await.unwrap_err());

        // GetHVEnb (0x0076): 24 B, Idempotent.
        assert!(read_hv_enabled_raw(&mut mock).await.unwrap());
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x0076);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 24);
        assert_eq!(
            mock.exchanges().last().unwrap().retry,
            RetryPolicy::Idempotent
        );

        // GetHV (0x0077): 24 B BE u32 * 1.5444, Idempotent.
        let hv_v = read_hv_actual_volts(&mut mock).await.unwrap();
        assert!((hv_v - 617.76).abs() < 1e-9_f64);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x0077);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 24);

        // GetDetTemperature (0x00FC): 24 B BE u32 cubic polynomial, Idempotent.
        let det_c = read_det_temperature_c(&mut mock).await.unwrap();
        assert!((det_c - (-2.165_828_75)).abs() < 1e-9_f64);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x00FC);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 24);

        // GetPCBTemp (0x01F4): 2 B LE u16 signed shift, Idempotent.
        let pcb_c = read_pcb_temperature_c(&mut mock).await.unwrap();
        assert!((pcb_c - 25.0).abs() < 1e-12_f64);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x01F4);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 2);

        // ShowStat (0x0093): 24 B, 10 ms ticks + upper-16 status flags.
        let st = read_show_status_raw(&mut mock).await.unwrap();
        assert_eq!(st.live_time_ticks_10ms, 250);
        assert_eq!(st.real_time_ticks_10ms, 300);
        assert_eq!(st.live_time(), Duration::from_millis(2500));
        assert_eq!(st.real_time(), Duration::from_millis(3000));
        assert_eq!(st.live_time_ticks_20ms(), 125);
        assert_eq!(st.real_time_ticks_20ms(), 150);
        assert!(st.active());
        assert!(st.hv_enabled());
        assert!(!st.insight_mode());
        assert!(st.list_mode());
        assert_eq!(st.acquisition_mode(), AcquisitionMode::List);
        // Verify ShowStat precedence: bit 2 (Sample/InSight) takes precedence over bit 3 (List).
        let both_modes = EthernetRawStatus {
            live_time_ticks_10ms: 0,
            real_time_ticks_10ms: 0,
            status_word: 0x000C_0000,
        };
        assert_eq!(both_modes.acquisition_mode(), AcquisitionMode::Sample);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x0093);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 24);

        // ShowVersion (0x009E): 34 B, Idempotent.
        let ver = read_version_string(&mut mock).await.unwrap();
        assert_eq!(ver, "DBAE-102");
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x009E);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 34);

        // GetDeviceInfo (0x2714): 104 B, Idempotent.
        let info = query_device_info_tcp(&mut mock).await.unwrap();
        assert_eq!(info.name, "DIGIBASEE");
        assert_eq!(info.mac_address, [0x00, 0x0A, 0x2D, 0xAB, 0xCD, 0xEF]);
        assert_eq!(info.mac_string(), "00:0a:2d:ab:cd:ef");
        assert_eq!(info.raw_response.len(), 104);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x2714);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 104);
    }

    #[tokio::test]
    async fn flash_fpga_and_ddcmd_wire_vectors() {
        let mut mock = MockEthernetTransport::new();
        mock.set_fpga_status(2);

        // StageFlashParam (0x002C) + QueryFlashParam (0x0067) + CommitFlash (0x2AFB) + ResetAppData (0x2AFD).
        stage_flash_param(&mut mock, "HV_TARG", "850")
            .await
            .unwrap();
        let ex_stage = mock.exchanges().last().unwrap();
        assert_eq!(ex_stage.cmd_id, 0x002C);
        assert_eq!(ex_stage.payload, b"HV_TARG\0850\0");
        assert_eq!(ex_stage.expected_rx_len, 2);
        assert_eq!(ex_stage.retry, RetryPolicy::NonIdempotent);

        let qval = query_flash_param(&mut mock, "HV_TARG").await.unwrap();
        assert_eq!(qval, "850");
        let ex_q = mock.exchanges().last().unwrap();
        assert_eq!(ex_q.cmd_id, 0x0067);
        assert_eq!(ex_q.payload, b"HV_TARG\0");
        assert_eq!(ex_q.expected_rx_len, 128);
        assert_eq!(ex_q.retry, RetryPolicy::Idempotent);

        drop(stage_flash_param(&mut mock, "", "x").await.unwrap_err());
        drop(stage_flash_param(&mut mock, "a\0b", "x").await.unwrap_err());
        drop(stage_flash_param(&mut mock, "k", "x\0y").await.unwrap_err());
        drop(query_flash_param(&mut mock, "").await.unwrap_err());
        drop(query_flash_param(&mut mock, "k\0").await.unwrap_err());

        commit_flash(&mut mock).await.unwrap();
        assert_eq!(mock.flash_commit_count(), 1);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x2AFB);
        assert_eq!(
            mock.exchanges().last().unwrap().retry,
            RetryPolicy::NonIdempotent
        );

        reset_app_data(&mut mock).await.unwrap();
        assert_eq!(mock.flash_params().len(), 0);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x2AFD);
        assert_eq!(
            mock.exchanges().last().unwrap().retry,
            RetryPolicy::NonIdempotent
        );

        // CheckFpgaStatus (0x2AFA) + RecoverFpga (0x2713 with 20 s timeout override).
        assert_eq!(check_fpga_status(&mut mock).await.unwrap(), 2);
        assert_eq!(mock.exchanges().last().unwrap().cmd_id, 0x2AFA);
        assert_eq!(mock.exchanges().last().unwrap().expected_rx_len, 1);
        assert_eq!(
            mock.exchanges().last().unwrap().retry,
            RetryPolicy::Idempotent
        );

        recover_fpga(&mut mock).await.unwrap();
        assert_eq!(mock.fpga_recovery_count(), 1);
        let ex_rec = mock.exchanges().last().unwrap();
        assert_eq!(ex_rec.cmd_id, 0x2713);
        assert_eq!(ex_rec.expected_rx_len, 1);
        assert_eq!(ex_rec.retry, RetryPolicy::NonIdempotent);
        assert_eq!(ex_rec.timeout_override, Some(Duration::from_secs(20)));
        assert_eq!(check_fpga_status(&mut mock).await.unwrap(), 0);

        // DDCmd0 & DDCmd1 passthrough.
        let s0 = dd_cmd0(&mut mock, 0x0022, RetryPolicy::NonIdempotent)
            .await
            .unwrap();
        assert_eq!(s0, (0, 0));
        let ex_dd0 = mock.exchanges().last().unwrap();
        assert_eq!(ex_dd0.cmd_id, 0x0022);
        assert_eq!(ex_dd0.payload, Vec::<u8>::new());
        assert_eq!(ex_dd0.expected_rx_len, 2);

        let s1 = dd_cmd1(&mut mock, 0x0046, 0x0102_0304, RetryPolicy::NonIdempotent)
            .await
            .unwrap();
        assert_eq!(s1, (0, 0));
        let ex_dd1 = mock.exchanges().last().unwrap();
        assert_eq!(ex_dd1.cmd_id, 0x0046);
        assert_eq!(ex_dd1.payload, vec![0x01, 0x02, 0x03, 0x04]);
        assert_eq!(ex_dd1.expected_rx_len, 2);
    }

    #[tokio::test]
    async fn nonzero_error_status_and_short_replies_are_rejected() {
        let mut reg_err = vec![0_u8; 26];
        if let Some(hdr) = reg_err.get_mut(..2) {
            hdr.copy_from_slice(&[131, 128]);
        }

        let mut tel_err = vec![0_u8; 24];
        if let Some(hdr) = tel_err.get_mut(..2) {
            hdr.copy_from_slice(&[131, 135]);
        }

        let mut transport = ScriptedTransport::new(vec![
            reg_err,
            tel_err,
            vec![129, 1],   // SetHV error
            vec![0; 10],    // Short ReadReg reply
            vec![131, 129], // DDCmd0 non-zero returned verbatim
        ]);

        assert!(matches!(
            read_reg_u16(&mut transport, 0x3100).await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 131,
                micro_code: 128
            })
        ));
        assert!(matches!(
            read_hv_actual_volts(&mut transport).await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 131,
                micro_code: 135
            })
        ));
        assert!(matches!(
            set_hv_dac(&mut transport, 100).await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 129,
                micro_code: 1
            })
        ));
        assert!(matches!(
            read_reg_u16(&mut transport, 0x3100).await,
            Err(DigiBaseError::Protocol(_))
        ));
        assert_eq!(
            dd_cmd0(&mut transport, 0x0022, RetryPolicy::NonIdempotent)
                .await
                .unwrap(),
            (131, 129)
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_ethernet_protocol_types() {
        let info = EthernetDeviceInfo {
            mac_address: [0x00, 0x0A, 0x2D, 0x11, 0x22, 0x33],
            name: "DIGIBASEE".to_owned(),
            raw_response: vec![0x55; DISCOVERY_REPLY_LEN],
        };
        assert_eq!(
            serde_json::from_str::<EthernetDeviceInfo>(&serde_json::to_string(&info).unwrap())
                .unwrap(),
            info
        );

        let status = EthernetRawStatus {
            live_time_ticks_10ms: 120,
            real_time_ticks_10ms: 140,
            status_word: 0x0003_0000,
        };
        assert_eq!(
            serde_json::from_str::<EthernetRawStatus>(&serde_json::to_string(&status).unwrap())
                .unwrap(),
            status
        );
    }
}
