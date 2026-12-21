//! Binary telemetry payload builders and USB wire encoding/decoding helpers.

use super::{COOLER_STATUS_LEN, HPRDS_RESPONSE_LEN, VMON3_RESPONSE_LEN};
use crate::transport::DetectiveUsbVariant;

/// Builds a realistic 196-byte big-endian `CoolerStatus` (`SHOW_VMON_BINARY 9`, §2.5.1) buffer.
///
/// Populates healthy HPGe cryocooler readings (`85.0 K` crystal temperature, `80.0 K` cold
/// tip, `300.0 K` body/controller, `12.0 V` power, `3000 RPM` fan).
#[must_use]
pub fn default_cooler_status_bytes() -> [u8; COOLER_STATUS_LEN] {
    let mut buf = [0_u8; COOLER_STATUS_LEN];
    if let Some(slot) = buf.get_mut(0x00) {
        *slot = 0; // bBlockCoolerStatus
    }
    if let Some(slot) = buf.get_mut(0x01) {
        *slot = 2; // bControllerType
    }
    if let Some(slot) = buf.get_mut(0x02..0x06) {
        slot.copy_from_slice(b"NONE"); // CoolerFaults
    }
    put_i32_be(&mut buf, 0x1A, 80_000); // lColdTipTemp (80.0 K)
    put_i32_be(&mut buf, 0x1E, 85_000); // lDetectorTemp (85.0 K)
    put_i32_be(&mut buf, 0x22, 300_000); // lControllerTemp (300.0 K)
    put_i32_be(&mut buf, 0x26, 1_234_500); // lElapsedCoolerHours (1234.5 h)
    put_i32_be(&mut buf, 0x2A, 12_000); // lCoolerPowerVoltage (12.0 V)
    put_i32_be(&mut buf, 0x2E, 6_500); // lCoolerDriveVoltage (6.5 V)
    put_i32_be(&mut buf, 0x32, 35_000); // lCommandPower (35.0 W)
    put_i32_be(&mut buf, 0x36, 34_800); // lMeasuredPower (34.8 W)
    put_i32_be(&mut buf, 0x3A, 60_000); // lFrequency (60.0 Hz)
    put_i32_be(&mut buf, 0x52, 0); // lOnBattery
    put_i32_be(&mut buf, 0x56, 85_000); // lCoolerSetPoint (85.0 K)
    put_i32_be(&mut buf, 0x5A, 3_000); // lCoolerFanSpeed (raw 3000 RPM)
    put_u16_be(&mut buf, 0x5E, 0); // uDSErrorCode
    put_i32_be(&mut buf, 0x60, 298_150); // lBodyTemp (298.15 K)
    if let Some(slot) = buf.get_mut(0x64..=0x66) {
        slot.copy_from_slice(&[0, 1, 1]); // bManualCoolerDriveEnabled, bCoolerEnabled, UserMode
    }
    if let Some(slot) = buf.get_mut(0x67..0x6B) {
        slot.copy_from_slice(b"CL01"); // ID
    }
    if let Some(slot) = buf.get_mut(0x6F..0x73) {
        slot.copy_from_slice(b"2.10"); // Version
    }
    if let Some(slot) = buf.get_mut(0x77..0x7B) {
        slot.copy_from_slice(b"NORM"); // Mode
    }
    if let Some(slot) = buf.get_mut(0x7F) {
        *slot = b'D'; // ControlSensor
    }
    put_i32_be(&mut buf, 0x80, 35_000); // Power
    put_i32_be(&mut buf, 0x84, 55_000); // UserMax
    put_i32_be(&mut buf, 0x88, 10_000); // UserMin
    put_i32_be(&mut buf, 0x8C, 45_000); // BatMax
    put_i32_be(&mut buf, 0x90, 85_000); // TTarget
    if let Some(slot) = buf.get_mut(0xA4..0xA7) {
        slot.copy_from_slice(b"AUT"); // Fan
    }
    if let Some(slot) = buf.get_mut(0xB0..0xB3) {
        slot.copy_from_slice(b"OFF"); // RLatch
    }
    if let Some(slot) = buf.get_mut(0xB4..0xBE) {
        slot.copy_from_slice(b"CL-MOCK-01"); // Serial
    }
    buf
}

/// Builds a realistic 94-byte big-endian `VMON3RESPONSE` (`SHOW_VMON_BINARY 3`, §2.5.2) buffer.
#[must_use]
pub fn default_vmon3_bytes() -> [u8; VMON3_RESPONSE_LEN] {
    let mut buf = [0_u8; VMON3_RESPONSE_LEN];
    put_u16_be(&mut buf, 0x00, 92); // BattLife (%)
    put_f32_be(&mut buf, 0x02, 0.12); // Dose
    put_i32_be(&mut buf, 0x06, 6_500); // CoolerDrive (6.5 V)
    put_i16_be(&mut buf, 0x0A, 0); // HVActual (V)
    put_i16_be(&mut buf, 0x0C, 3_000); // HVTarget (V)
    put_u16_be(&mut buf, 0x0E, 0); // HVStatus
    if let Some(slot) = buf.get_mut(0x10) {
        *slot = 1; // CoolerOn
    }
    put_u16_be(&mut buf, 0x11, 3_300); // P3r3 (mV)
    put_i16_be(&mut buf, 0x13, 12_050); // P12 (mV)
    put_i16_be(&mut buf, 0x15, -12_020); // N12 (mV)
    put_i32_be(&mut buf, 0x17, 85_000); // DetectorTemperature (85.0 K)
    put_i32_be(&mut buf, 0x1B, 80_000); // ColdTipTemperature (80.0 K)
    put_i32_be(&mut buf, 0x1F, 298_150); // BodyTemperature (298.15 K)
    put_u16_be(&mut buf, 0x23, 0); // IonPumpV
    put_u16_be(&mut buf, 0x25, 0); // IonPumpI
    put_i16_be(&mut buf, 0x27, 0); // GainStabAdj
    if let Some(slot) = buf.get_mut(0x29..=0x2B) {
        slot.copy_from_slice(&[1, 0, 1]); // BatteryState, GainStabEnabled, NeutronStatus
    }
    put_f32_be(&mut buf, 0x2C, 25.0); // NeutronTemperature
    put_f32_be(&mut buf, 0x30, 1_100.0); // NeutronBias
    put_u16_be(&mut buf, 0x34, 3_000); // FanSpeed (RPM)
    if let Some(slot) = buf.get_mut(0x36..0x3F) {
        slot.copy_from_slice(b"He-3 Mock"); // NeutronDescription
    }
    if let Some(slot) = buf.get_mut(0x56..0x5E) {
        slot.copy_from_slice(b"N-000001"); // NeutronSerNo
    }
    buf
}

/// Builds a realistic 47-byte big-endian `HPRDSRESP` (`SHOW_HPRDS_BINARY`, §2.5.3) buffer.
#[must_use]
pub fn default_hprds_bytes() -> [u8; HPRDS_RESPONSE_LEN] {
    let mut buf = [0_u8; HPRDS_RESPONSE_LEN];
    put_u32_be(&mut buf, 0x00, 500); // truetime (20 ms ticks = 10 s)
    put_u32_be(&mut buf, 0x04, 490); // livetime (20 ms ticks = 9.8 s)
    put_u32_be(&mut buf, 0x08, 12); // gm
    put_u32_be(&mut buf, 0x0C, 3); // neutrons
    put_u32_be(&mut buf, 0x10, 420); // gammas
    put_u32_be(&mut buf, 0x14, 0); // ExtCnts
    put_u32_be(&mut buf, 0x18, 0); // ExtCnts2
    put_u32_be(&mut buf, 0x1C, 0); // gm2
    put_u32_be(&mut buf, 0x20, 42); // crm
    put_u32_be(&mut buf, 0x24, 1); // SequenceNumber
    put_f32_be(&mut buf, 0x28, 0.15); // Dose
    put_i16_be(&mut buf, 0x2C, 0); // GainAdj
    if let Some(slot) = buf.get_mut(0x2E) {
        *slot = 0; // ExternalInputs
    }
    buf
}

pub(super) const fn u32_to_i32_bits(val: u32) -> i32 {
    i32::from_be_bytes(val.to_be_bytes())
}

pub(super) const fn i32_to_u32_bits(val: i32) -> u32 {
    u32::from_be_bytes(val.to_be_bytes())
}

pub(super) const fn default_feature_mask(
    variant: DetectiveUsbVariant,
    in_mca_mode: bool,
) -> [u32; 4] {
    let mut word0 = 0x0039_1927_u32;
    let word1 = 0x408A_400C_u32;
    let word2 = 0x13A0_1500_u32; // includes ADVSTOREDSPECTRA
    let mut word3 = 0x0006_3E09_u32; // includes IDREPORTS
    if in_mca_mode {
        word0 |= 0x0000_8000; // MIOFEAT_MANPZ
        word3 &= 0xFFFF_C5FF;
    }
    if variant.uses_high_speed_get_data() {
        word3 |= 0x0100_0000; // MIOFEAT_PINGPONG
    }
    [word0, word1, word2, word3]
}

pub(super) fn default_version_string(variant: DetectiveUsbVariant) -> String {
    match variant {
        DetectiveUsbVariant::Detective => "DET-310".to_owned(),
        DetectiveUsbVariant::MicroDetective => "DETU-320".to_owned(),
        DetectiveUsbVariant::Detective200 => "DET2-330".to_owned(),
        DetectiveUsbVariant::Ldm => "DETL-340".to_owned(),
        DetectiveUsbVariant::Idm200 => "DETM-350".to_owned(),
        DetectiveUsbVariant::DetectiveXBoard => "DETB-400".to_owned(),
        DetectiveUsbVariant::DetectiveX => "DETX-410".to_owned(),
    }
}

pub(super) fn default_serial_string(variant: DetectiveUsbVariant) -> String {
    match variant {
        DetectiveUsbVariant::Detective => "MOCK-DET-0001".to_owned(),
        DetectiveUsbVariant::MicroDetective => "MOCK-MDET-0001".to_owned(),
        DetectiveUsbVariant::Detective200 => "MOCK-D200-0001".to_owned(),
        DetectiveUsbVariant::Ldm => "MOCK-LDM-0001".to_owned(),
        DetectiveUsbVariant::Idm200 => "MOCK-IDM200-0001".to_owned(),
        DetectiveUsbVariant::DetectiveXBoard => "MOCK-DXB-0001".to_owned(),
        DetectiveUsbVariant::DetectiveX => "MOCK-DX-0001".to_owned(),
    }
}

pub(super) fn u64_to_f32_lossy(val: u64) -> f32 {
    const TWO_POW_16: f32 = 65_536.0_f32;
    const TWO_POW_32: f32 = TWO_POW_16 * TWO_POW_16;
    const TWO_POW_48: f32 = TWO_POW_32 * TWO_POW_16;
    let limb0 = f32::from(u16::try_from(val & 0xFFFF).unwrap_or(0));
    let limb1 = f32::from(u16::try_from((val >> 16_u32) & 0xFFFF).unwrap_or(0));
    let limb2 = f32::from(u16::try_from((val >> 32_u32) & 0xFFFF).unwrap_or(0));
    let limb3 = f32::from(u16::try_from((val >> 48_u32) & 0xFFFF).unwrap_or(0));
    limb3.mul_add(
        TWO_POW_48,
        limb2.mul_add(TWO_POW_32, limb1.mul_add(TWO_POW_16, limb0)),
    )
}

pub(super) fn read_word_slice(
    source: &[u32],
    start: usize,
    count: usize,
    max_rx_len: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(count.saturating_mul(4).min(max_rx_len));
    for idx_off in 0..count {
        let word = start
            .checked_add(idx_off)
            .and_then(|idx| source.get(idx))
            .copied()
            .unwrap_or(0);
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

pub(super) fn reply_ok() -> Vec<u8> {
    vec![0x00, 0x00]
}

pub(super) fn reply_err(mac: u8, mic: u8) -> Vec<u8> {
    vec![mac, mic]
}

pub(super) fn reply_u32(val: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(6);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&val.to_be_bytes());
    out
}

pub(super) fn reply_u32x2(val1: u32, val2: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&val1.to_be_bytes());
    out.extend_from_slice(&val2.to_be_bytes());
    out
}

pub(super) fn reply_u32x3(val1: u32, val2: u32, val3: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&val1.to_be_bytes());
    out.extend_from_slice(&val2.to_be_bytes());
    out.extend_from_slice(&val3.to_be_bytes());
    out
}

pub(super) fn reply_u32x4(val1: u32, val2: u32, val3: u32, val4: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&val1.to_be_bytes());
    out.extend_from_slice(&val2.to_be_bytes());
    out.extend_from_slice(&val3.to_be_bytes());
    out.extend_from_slice(&val4.to_be_bytes());
    out
}

pub(super) fn reply_f32(val: f32) -> Vec<u8> {
    reply_u32(val.to_bits())
}

pub(super) fn reply_f32x3(val1: f32, val2: f32, val3: f32) -> Vec<u8> {
    reply_u32x3(val1.to_bits(), val2.to_bits(), val3.to_bits())
}

pub(super) fn reply_raw_struct(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len().saturating_add(2));
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(bytes);
    out
}

pub(super) fn reply_string(text: &str, total_len: usize) -> Vec<u8> {
    let total = total_len.max(2);
    let mut out = vec![0x00; total];
    let payload_cap = total.saturating_sub(2);
    let src = text.as_bytes();
    let copy_len = src.len().min(payload_cap);
    if let Some(dst) = out.get_mut(2..2_usize.saturating_add(copy_len)) {
        if let Some(src_slice) = src.get(..copy_len) {
            dst.copy_from_slice(src_slice);
        }
    }
    out
}

pub(super) fn read_u32_be(buf: &[u8], offset: usize) -> Option<u32> {
    let slice = buf.get(offset..offset.saturating_add(4))?;
    let [b0, b1, b2, b3, ..] = slice else {
        return None;
    };
    Some(u32::from_be_bytes([*b0, *b1, *b2, *b3]))
}

pub(super) fn read_f32_be(buf: &[u8], offset: usize) -> Option<f32> {
    read_u32_be(buf, offset).map(f32::from_bits)
}

pub(super) fn parse_cstr(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(bytes.get(..end).unwrap_or(bytes)).into_owned()
}

pub(super) fn parse_two_cstrs(bytes: &[u8]) -> (String, String) {
    let first_end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let first = String::from_utf8_lossy(bytes.get(..first_end).unwrap_or(bytes)).into_owned();
    let rest = bytes.get(first_end.saturating_add(1)..).unwrap_or(&[]);
    let second = parse_cstr(rest);
    (first, second)
}

pub(super) fn put_u16_be(buf: &mut [u8], offset: usize, val: u16) {
    if let Some(slot) = buf.get_mut(offset..offset.saturating_add(2)) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
}

pub(super) fn put_i16_be(buf: &mut [u8], offset: usize, val: i16) {
    if let Some(slot) = buf.get_mut(offset..offset.saturating_add(2)) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
}

pub(super) fn put_u32_be(buf: &mut [u8], offset: usize, val: u32) {
    if let Some(slot) = buf.get_mut(offset..offset.saturating_add(4)) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
}

pub(super) fn put_i32_be(buf: &mut [u8], offset: usize, val: i32) {
    if let Some(slot) = buf.get_mut(offset..offset.saturating_add(4)) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
}

pub(super) fn put_f32_be(buf: &mut [u8], offset: usize, val: f32) {
    if let Some(slot) = buf.get_mut(offset..offset.saturating_add(4)) {
        slot.copy_from_slice(&val.to_be_bytes());
    }
}
