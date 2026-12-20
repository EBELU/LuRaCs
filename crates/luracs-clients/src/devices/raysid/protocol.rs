//! Low-level `RaySID` BLE Transparent UART packet encoders, decoders, and checksums.

use uuid::{Uuid, uuid};

use crate::driver::DeviceError;

/// Maximum payload bytes in a TX2 packet (total framed length = `payload + 8 <= 255`).
pub const MAX_TX2_PAYLOAD_LEN: usize = 247;
/// Number of MCA channels in a `RaySID` spectrum (`1800`).
pub const NUM_CHANNELS: usize = 1800;
/// BLE GATT notify characteristic UUID (`RX` from peripheral).
pub const RX_UUID: Uuid = uuid!("49535343-1e4d-4bd9-ba61-23c647249616");
/// BLE Microchip Transparent UART service UUID.
pub const SERVICE_UUID: Uuid = uuid!("49535343-fe7d-4ae5-8fa9-9fafd205e455");
/// BLE GATT write characteristic UUID (`TX` to peripheral).
pub const TX_UUID: Uuid = uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3");

/// Minimum count-rate floor (`counts/s`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_CPS: f64 = 1_000_000.0;
/// Minimum ambient dose-rate floor (`µSv/h`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_DOSE_USV_H: f64 = 100_000.0;

/// Decoded count-rate and dose-rate telemetry from a `0x17` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedCps {
    /// Gamma count rate in `counts/s`.
    pub cps: f64,
    /// Ambient dose rate in `uSv/h`.
    pub dose_rate: f64,
    /// Whether the hardware radiation overload / saturation flag (`data[14] > 1`) is active.
    pub overloaded: bool,
}

/// Decoded spectrum metadata from a `0x01` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedMeta {
    /// Total accumulated gamma counts.
    pub counts: u32,
    /// Acquisition uptime in seconds (`12 Hz` hardware ticks).
    pub uptime_secs: f64,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
}

/// Decoded range of spectrum channels from a `0x30`..=`0x32` compressed packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedSpectrumChunk {
    /// First channel index (inclusive) covered by `values`.
    pub start_ch: usize,
    /// Ending channel index (exclusive) after decoding all deltas.
    pub end_ch: usize,
    /// Expanded per-channel count values.
    pub values: Vec<f64>,
}

/// Decoded hardware status from a `0x02` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedStatus {
    /// Battery charge percentage (`0..=100`).
    pub battery: u8,
    /// Internal temperature in degrees Celsius (`°C`).
    pub temperature: f64,
    /// Whether the battery is currently charging.
    pub charging: bool,
    /// Whether crystal temperature is within nominal operating bounds.
    pub temp_ok: bool,
    /// Whether at least one MCA channel counter has saturated.
    pub channel_full: bool,
    /// Cumulative internal UART framing error counter.
    pub uart_errors: u16,
}

/// `RaySID` spectrum energy range presets sent with the `0x10` reset command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EnergyRange {
    /// Low range (`25..1000 keV`).
    Low = 8,
    /// Mid range (`30..2000 keV`).
    Mid = 4,
    /// High range (`40..3500 keV`).
    High = 2,
}

/// Accumulates 1,800-channel spectrum chunks and metadata from `RaySID`.
#[derive(Debug, Clone)]
pub struct SpectrumAccumulator {
    /// Full 1,800-channel spectrum buffer.
    pub spectrum: Vec<f64>,
    /// Total accumulated counts from the latest metadata packet.
    pub counts: u32,
    /// Accumulated acquisition uptime in seconds (`s`).
    pub uptime_secs: f64,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
}

struct SpectrumDecodeState<'a> {
    pos: usize,
    x: usize,
    current_value: i32,
    channel_div: usize,
    values: &'a mut Vec<f64>,
}

/// Builds a keepalive and active-tab ping command (`0x12`).
#[must_use]
pub fn build_ping_packet(active_tab: u8, unix_secs: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity(6);
    data.push(0x12);
    data.push(active_tab);
    data.extend_from_slice(&unix_secs.to_be_bytes());
    data
}

/// Builds a spectrum reset and energy-range selection command (`0x10`).
#[must_use]
pub const fn build_reset_packet(range: EnergyRange) -> [u8; 2] {
    [0x10, range as u8]
}

/// Builds a spectrum range request (`0x3E`, inclusive `start_ch..=end_ch`).
#[must_use]
pub fn build_spectrum_request(start_ch: u16, end_ch: u16) -> Vec<u8> {
    let end_excl = end_ch.saturating_add(1);
    let mut data = Vec::with_capacity(5);
    data.push(0x3E);
    data.extend_from_slice(&start_ch.to_be_bytes());
    data.extend_from_slice(&end_excl.to_be_bytes());
    data
}

/// Builds a TX2-framed `RaySID` command packet (`[0xFF][crc2][0xEE][crc1: u32 BE][data...][total_len: u8]`).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `data.len() > MAX_TX2_PAYLOAD_LEN` (`247` bytes).
pub fn build_tx2_packet(data: &[u8]) -> Result<Vec<u8>, DeviceError> {
    if data.len() > MAX_TX2_PAYLOAD_LEN {
        return Err(DeviceError::Protocol(format!(
            "TX2 payload length {} exceeds maximum {MAX_TX2_PAYLOAD_LEN}",
            data.len()
        )));
    }
    let crc1 = calculate_array_crc(data);
    let inner_len = data.len() + 5;
    let mut inner = Vec::with_capacity(inner_len);
    inner.push(0xEE);
    inner.extend_from_slice(&crc1.to_be_bytes());
    inner.extend_from_slice(data);

    let c2 = crc2(&inner);
    let total_len = inner_len + 3;

    let mut pkt = Vec::with_capacity(total_len);
    pkt.push(0xFF);
    pkt.push(c2);
    pkt.extend_from_slice(&inner);
    pkt.push(total_len as u8);
    Ok(pkt)
}

fn calculate_array_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for chunk in data.chunks(4) {
        let mut word = 0u32;
        for (i, &b) in chunk.iter().enumerate() {
            word |= u32::from(b) << (i * 8);
        }
        crc = crc.wrapping_add(word);
    }
    crc
}

/// Computes the 24-bit XOR checksum over 3-byte big-endian words used by `RaySID` RX frames.
#[must_use]
pub fn checksum_decode(data: &[u8]) -> u32 {
    let mut out = 0u32;
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        out ^= (b0 << 16) | (b1 << 8) | b2;
    }
    out & 0x00FF_FFFF
}

fn crc2(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Decodes a `0x17` CPS and dose-rate packet, surfacing high saturation values when overloaded (`data[14] > 1`).
#[must_use]
pub fn decode_cps_packet(data: &[u8]) -> Option<DecodedCps> {
    let overloaded = data.len() >= 15 && data[14] > 1;

    let mut cps = None;
    let mut dose = None;
    let sets = if data.len() > 20 { 12 } else { 2 };

    for k in 0..sets {
        let base = k * 3 + 2;
        if base + 2 >= data.len() {
            break;
        }
        let dtype = data[base];
        let raw_u16 = u16::from_le_bytes([data[base + 1], data[base + 2]]);
        let value = unpack_value(raw_u16) / 600.0;
        if dtype == 0 {
            cps = Some(value);
        } else if dtype == 1 {
            dose = Some(value * 10.0 / 1000.0);
        }
    }

    if overloaded {
        let sat_cps = cps.unwrap_or(0.0).max(OVERLOAD_MIN_CPS);
        let sat_dose = dose.unwrap_or(0.0).max(OVERLOAD_MIN_DOSE_USV_H);
        return Some(DecodedCps {
            cps: sat_cps,
            dose_rate: sat_dose,
            overloaded: true,
        });
    }

    Some(DecodedCps {
        cps: cps?,
        dose_rate: dose?,
        overloaded: false,
    })
}

/// Decodes a `0x01` spectrum metadata packet.
#[must_use]
pub fn decode_meta_packet(data: &[u8]) -> Option<DecodedMeta> {
    if data.len() < 17 {
        return None;
    }
    let counts = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
    let uptime_raw = u32::from_le_bytes([data[6], data[7], data[8], data[9]]);
    // NOTE: RaySID firmware increments the uptime counter at 12 Hz.
    let uptime_secs = f64::from(uptime_raw) / 12.0;
    let energy = u32::from_le_bytes([data[10], data[11], data[12], data[13]]);
    let high_energy_counts =
        u32::from(data[14]) | (u32::from(data[15]) << 8) | (u32::from(data[16]) << 16);

    Some(DecodedMeta {
        counts,
        uptime_secs,
        energy,
        high_energy_counts,
    })
}

/// Decodes a `0x30`, `0x31`, or `0x32` delta-compressed spectrum chunk packet.
pub fn decode_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    if data.len() < 7 {
        return None;
    }
    let total_bytes = if data[0] == 0 {
        256
    } else {
        usize::from(data[0])
    };
    let pkt = if data.len() > total_bytes + 1 {
        &data[..=total_bytes]
    } else {
        data
    };
    if pkt.len() < 7 {
        return None;
    }

    let channel_div: usize = match pkt[1] {
        0x30 => 1,
        0x31 => 3,
        0x32 => 9,
        _ => return None,
    };

    let start_ch = usize::from(u16::from_le_bytes([pkt[2], pkt[3]]));
    let initial_value: i32 =
        i32::from(pkt[4]) | (i32::from(pkt[5]) << 8) | (i32::from(pkt[6]) << 16);

    let mut values = Vec::new();
    let mut state = SpectrumDecodeState {
        pos: 7,
        x: start_ch,
        current_value: initial_value,
        channel_div,
        values: &mut values,
    };

    if !state.push_div() {
        return None;
    }

    // Exclude trailing 3-byte checksum before delta decoding
    let body_end = pkt.len().saturating_sub(3).max(7);
    let body = &pkt[..body_end];

    while state.pos < body.len() {
        let header = body[state.pos];
        state.pos += 1;

        let (point_type, point_amount) = if header == 0 {
            (4u8, 1usize)
        } else {
            (header >> 6, usize::from(header & 0x3F))
        };

        state.decode_delta_block(body, point_type, point_amount)?;
    }

    let end_ch = state.x;
    Some(DecodedSpectrumChunk {
        start_ch,
        end_ch,
        values,
    })
}

/// Decodes a `0x02` hardware status packet.
#[must_use]
pub fn decode_status_packet(data: &[u8]) -> Option<DecodedStatus> {
    if data.len() < 14 {
        return None;
    }
    let temp_raw = u16::from_le_bytes([data[2], data[3]]);
    let temperature = f64::from(temp_raw) / 10.0 - 100.0;
    let battery = (u16::from_le_bytes([data[4], data[5]]) & 0xFF) as u8;
    let charging = (data[6] & 0x01) != 0;
    let state = data[11];
    let temp_ok = (state & 0x01) != 0;
    let channel_full = (state & 0x02) != 0;
    let uart_errors = u16::from_le_bytes([data[12], data[13]]);

    Some(DecodedStatus {
        battery,
        temperature,
        charging,
        temp_ok,
        channel_full,
        uart_errors,
    })
}

fn unpack_value(v: u16) -> f64 {
    // NOTE: RaySID encodes rate values as `(mantissa = v % 6000) * 10^(v / 6000)`.
    let mult10 = u32::from(v / 6000);
    let res = f64::from(v % 6000);
    res * 10.0_f64.powi(mult10 as i32)
}

/// Verifies a `0x17` CPS packet checksum (`packet[1..len-4]` top 16 bits match `[len-3, len-4]`).
#[must_use]
pub fn verify_cps_checksum(packet: &[u8]) -> bool {
    if packet.len() < 6 {
        return false;
    }
    let payload = &packet[1..packet.len() - 4];
    let calc = checksum_decode(payload);
    let calc_b0 = ((calc >> 16) & 0xFF) as u8;
    let calc_b1 = ((calc >> 8) & 0xFF) as u8;
    let exp_b1 = packet[packet.len() - 4];
    let exp_b0 = packet[packet.len() - 3];
    calc_b0 == exp_b0 && calc_b1 == exp_b1
}

/// Verifies a 24-bit spectrum packet checksum stored in the last 3 bytes (little-endian).
///
/// Requires at least 10 bytes (7-byte spectrum header + 3-byte checksum).
#[must_use]
pub fn verify_spectrum_checksum(packet: &[u8]) -> bool {
    if packet.len() < 10 {
        return false;
    }
    let payload = &packet[..packet.len() - 3];
    let chk = &packet[packet.len() - 3..];
    let expected = u32::from(chk[0]) | (u32::from(chk[1]) << 8) | (u32::from(chk[2]) << 16);
    checksum_decode(payload) == expected
}

impl EnergyRange {
    /// Returns the canonical UI setting label matching `settings_schema`.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Low => "Low (25-1000 keV)",
            Self::Mid => "Mid (30-2000 keV)",
            Self::High => "High (40-3500 keV)",
        }
    }

    /// Parses a UI setting choice string into an [`EnergyRange`].
    #[must_use]
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "Low (25-1000 keV)" | "Low" => Some(Self::Low),
            "Mid (30-2000 keV)" | "Mid" => Some(Self::Mid),
            "High (40-3500 keV)" | "High" => Some(Self::High),
            _ => None,
        }
    }
}

impl SpectrumAccumulator {
    /// Copies a decoded spectrum chunk into the corresponding channel slice of `self.spectrum`.
    pub fn insert(&mut self, chunk: &DecodedSpectrumChunk) {
        if (chunk.start_ch == 0 && chunk.end_ch == 0) || chunk.start_ch >= self.spectrum.len() {
            return;
        }
        let end = chunk.end_ch.min(self.spectrum.len());
        let len = end.saturating_sub(chunk.start_ch).min(chunk.values.len());
        self.spectrum[chunk.start_ch..chunk.start_ch + len].copy_from_slice(&chunk.values[..len]);
    }

    /// Creates a zero-initialized 1,800-channel accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spectrum: vec![0.0; NUM_CHANNELS],
            counts: 0,
            uptime_secs: 0.0,
            energy: 0,
            high_energy_counts: 0,
        }
    }

    /// Zeros all channel counts and metadata counters.
    pub fn reset(&mut self) {
        self.spectrum.fill(0.0);
        self.counts = 0;
        self.uptime_secs = 0.0;
        self.energy = 0;
        self.high_energy_counts = 0;
    }

    /// Updates total counts, uptime, and energy metadata from a decoded `0x01` packet.
    pub const fn update_meta(&mut self, meta: &DecodedMeta) {
        self.counts = meta.counts;
        self.uptime_secs = meta.uptime_secs;
        self.energy = meta.energy;
        self.high_energy_counts = meta.high_energy_counts;
    }
}

impl Default for SpectrumAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumDecodeState<'_> {
    fn decode_12bit_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0;
        while count < point_amount {
            if self.pos + 1 >= pkt.len() {
                return None;
            }
            let mut diff1 = (i32::from(pkt[self.pos]) << 4) | (i32::from(pkt[self.pos + 1]) >> 4);
            if diff1 >= 0x800 {
                diff1 -= 0x1000;
            }
            self.push_delta(diff1)?;
            count += 1;
            self.pos += 2;

            if count < point_amount {
                let byte = *pkt.get(self.pos)?;
                let mut diff2 = ((i32::from(pkt[self.pos - 1]) & 0x0F) << 8) | i32::from(byte);
                if diff2 >= 0x800 {
                    diff2 -= 0x1000;
                }
                self.push_delta(diff2)?;
                count += 1;
                self.pos += 1;
            }
        }
        Some(())
    }

    fn decode_delta_block(
        &mut self,
        pkt: &[u8],
        point_type: u8,
        point_amount: usize,
    ) -> Option<()> {
        match point_type {
            0 => self.decode_nibble_deltas(pkt, point_amount),
            1 => {
                for _ in 0..point_amount {
                    let byte = *pkt.get(self.pos)?;
                    self.push_delta(i32::from(byte as i8))?;
                    self.pos += 1;
                }
                Some(())
            }
            2 => self.decode_12bit_deltas(pkt, point_amount),
            3 => {
                for _ in 0..point_amount {
                    if self.pos + 1 >= pkt.len() {
                        return None;
                    }
                    let diff = i32::from(i16::from_le_bytes([pkt[self.pos], pkt[self.pos + 1]]));
                    self.push_delta(diff)?;
                    self.pos += 2;
                }
                Some(())
            }
            4 => {
                if self.pos + 2 >= pkt.len() {
                    return None;
                }
                let mut diff = i32::from(pkt[self.pos + 2])
                    | (i32::from(pkt[self.pos + 1]) << 8)
                    | (i32::from(pkt[self.pos]) << 16);
                if diff > 0x7F_FFFF {
                    diff -= 0x100_0000;
                }
                self.push_delta(diff)?;
                self.pos += 3;
                Some(())
            }
            _ => None,
        }
    }

    fn decode_nibble_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0;
        while count < point_amount {
            let byte = *pkt.get(self.pos)?;
            let hi_nibble = i32::from(byte >> 4);
            let diff1 = if hi_nibble > 7 {
                hi_nibble - 16
            } else {
                hi_nibble
            };
            self.push_delta(diff1)?;
            count += 1;

            if count < point_amount {
                let lo_nibble = i32::from(byte & 0x0F);
                let diff2 = if lo_nibble > 7 {
                    lo_nibble - 16
                } else {
                    lo_nibble
                };
                self.push_delta(diff2)?;
                count += 1;
            }
            self.pos += 1;
        }
        Some(())
    }

    fn push_delta(&mut self, diff: i32) -> Option<()> {
        self.current_value = self.current_value.checked_add(diff)?;
        if self.push_div() { Some(()) } else { None }
    }

    fn push_div(&mut self) -> bool {
        let scaled = (f64::from(self.current_value) / (self.channel_div as f64)).max(0.0);
        for _ in 0..self.channel_div {
            if self.x >= NUM_CHANNELS {
                return false;
            }
            self.values.push(scaled);
            self.x += 1;
        }
        true
    }
}
