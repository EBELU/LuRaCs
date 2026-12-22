//! Spectrum accumulator and delta/linear/sparse spectrum packet decoders for `RaySID`.

use super::decode::{strip_optional_delimiter, unpack_value};
use super::{
    DecodedMeta, DecodedSpectrumChunk, NUM_CHANNELS, SparseSpectrumEntry, usize_to_f64,
};

/// Accumulates 1,800-channel spectrum chunks and metadata from `RaySID`.
#[derive(Debug, Clone)]
pub struct SpectrumAccumulator {
    /// Total accumulated counts from the latest metadata packet.
    pub counts: u32,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
    /// Full 1,800-channel spectrum buffer.
    pub spectrum: Vec<f64>,
    /// Accumulated acquisition uptime in seconds (`s`).
    pub uptime_secs: f64,
}

struct SpectrumDecodeState<'acc> {
    channel_div: usize,
    current_value: i32,
    pos: usize,
    values: &'acc mut Vec<f64>,
    x_pos: usize,
}

impl SpectrumAccumulator {
    /// Copies a decoded spectrum chunk into the corresponding channel slice of `self.spectrum`.
    pub fn insert(&mut self, chunk: &DecodedSpectrumChunk) {
        if (chunk.start_ch == 0 && chunk.end_ch == 0) || chunk.start_ch >= self.spectrum.len() {
            return;
        }
        let end = chunk.end_ch.min(self.spectrum.len());
        let len = end.saturating_sub(chunk.start_ch).min(chunk.values.len());
        if let (Some(dst), Some(src)) = (
            self.spectrum
                .get_mut(chunk.start_ch..chunk.start_ch.saturating_add(len)),
            chunk.values.get(..len),
        ) {
            dst.copy_from_slice(src);
        }
    }

    /// Applies sparse live channel updates (`148..=171` packets) into `self.spectrum`.
    pub fn insert_sparse(&mut self, entries: &[SparseSpectrumEntry]) {
        for entry in entries {
            if entry.channel_div > 0
                && let Some(end) = entry.start_ch.checked_add(entry.channel_div)
                && let Some(dst) = self.spectrum.get_mut(entry.start_ch..end)
            {
                dst.fill(entry.scaled_value);
            }
        }
    }

    /// Creates a zero-initialized 1,800-channel accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            counts: 0,
            energy: 0,
            high_energy_counts: 0,
            spectrum: vec![0.0_f64; NUM_CHANNELS],
            uptime_secs: 0.0_f64,
        }
    }

    /// Zeros all channel counts and metadata counters.
    pub fn reset(&mut self) {
        self.spectrum.fill(0.0_f64);
        self.counts = 0;
        self.uptime_secs = 0.0_f64;
        self.energy = 0;
        self.high_energy_counts = 0;
    }

    /// Updates total counts, uptime, and energy metadata from a decoded `0x01` packet,
    /// clearing stale spectrum bins when a device-initiated spectrum restart is detected.
    pub fn update_meta(&mut self, meta: &DecodedMeta) {
        if u64::from(meta.counts).saturating_mul(2) < u64::from(self.counts) {
            self.spectrum.fill(0.0_f64);
        }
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
        let mut count = 0_usize;
        while count < point_amount {
            let b0 = *pkt.get(self.pos)?;
            let b1 = *pkt.get(self.pos.saturating_add(1))?;
            let mut diff1 = (i32::from(b0) << 4_i32) | (i32::from(b1) >> 4_i32);
            if diff1 >= 0x800_i32 {
                diff1 = diff1.saturating_sub(0x1000_i32);
            }
            self.push_delta(diff1)?;
            count = count.saturating_add(1);
            self.pos = self.pos.saturating_add(2);

            if count < point_amount {
                let prev = *pkt.get(self.pos.saturating_sub(1))?;
                let byte = *pkt.get(self.pos)?;
                let mut diff2 = ((i32::from(prev) & 0x0F_i32) << 8_i32) | i32::from(byte);
                if diff2 >= 0x800_i32 {
                    diff2 = diff2.saturating_sub(0x1000_i32);
                }
                self.push_delta(diff2)?;
                count = count.saturating_add(1);
                self.pos = self.pos.saturating_add(1);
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
                    self.push_delta(i32::from(byte.cast_signed()))?;
                    self.pos = self.pos.saturating_add(1);
                }
                Some(())
            }
            2 => self.decode_12bit_deltas(pkt, point_amount),
            3 => {
                for _ in 0..point_amount {
                    let lo = *pkt.get(self.pos)?;
                    let hi = *pkt.get(self.pos.saturating_add(1))?;
                    let diff = i32::from(i16::from_le_bytes([lo, hi]));
                    self.push_delta(diff)?;
                    self.pos = self.pos.saturating_add(2);
                }
                Some(())
            }
            4 => {
                let b0 = *pkt.get(self.pos)?;
                let b1 = *pkt.get(self.pos.saturating_add(1))?;
                let b2 = *pkt.get(self.pos.saturating_add(2))?;
                let mut diff =
                    i32::from(b2) | (i32::from(b1) << 8_i32) | (i32::from(b0) << 16_i32);
                if diff > 0x7F_FFFF_i32 {
                    diff = diff.saturating_sub(0x0100_0000_i32);
                }
                self.push_delta(diff)?;
                self.pos = self.pos.saturating_add(3);
                Some(())
            }
            _ => None,
        }
    }

    fn decode_nibble_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0_usize;
        while count < point_amount {
            let byte = *pkt.get(self.pos)?;
            let hi_nibble = i32::from(byte >> 4_u8);
            let diff1 = if hi_nibble > 7_i32 {
                hi_nibble.saturating_sub(16_i32)
            } else {
                hi_nibble
            };
            self.push_delta(diff1)?;
            count = count.saturating_add(1);

            if count < point_amount {
                let lo_nibble = i32::from(byte & 0x0F_u8);
                let diff2 = if lo_nibble > 7_i32 {
                    lo_nibble.saturating_sub(16_i32)
                } else {
                    lo_nibble
                };
                self.push_delta(diff2)?;
                count = count.saturating_add(1);
            }
            self.pos = self.pos.saturating_add(1);
        }
        Some(())
    }

    fn push_delta(&mut self, diff: i32) -> Option<()> {
        self.current_value = self.current_value.checked_add(diff)?;
        self.push_div();
        Some(())
    }

    fn push_div(&mut self) {
        let scaled = (f64::from(self.current_value) / usize_to_f64(self.channel_div)).max(0.0_f64);
        for _ in 0..self.channel_div {
            if self.x_pos < NUM_CHANNELS {
                self.values.push(scaled);
            }
            self.x_pos = self.x_pos.saturating_add(1);
        }
    }
}

/// Decodes a `0x30`, `0x31`, or `0x32` delta-compressed spectrum chunk packet.
#[must_use]
pub fn decode_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    let first = *data.first()?;
    if data.len() < 7 {
        return None;
    }
    let pkt = strip_optional_delimiter(data).unwrap_or_else(|| {
        let total_bytes = if first == 0 { 256 } else { usize::from(first) };
        if total_bytes >= 7 && data.len() > total_bytes {
            data.get(..total_bytes).unwrap_or(data)
        } else {
            data
        }
    });
    let (&[_, opcode, start0, start1, val0, val1, val2], _) = pkt.split_first_chunk::<7>()?;

    let channel_div: usize = match opcode {
        0x30 => 1,
        0x31 => 3,
        0x32 => 9,
        _ => return None,
    };

    let start_ch = usize::from(u16::from_le_bytes([start0, start1]));
    let mut initial_value: i32 =
        i32::from(val0) | (i32::from(val1) << 8_i32) | (i32::from(val2) << 16_i32);
    if initial_value > 0x7F_FFFF_i32 {
        initial_value = initial_value.saturating_sub(0x0100_0000_i32);
    }

    if start_ch >= NUM_CHANNELS {
        return None;
    }
    let mut values = Vec::new();
    let mut state = SpectrumDecodeState {
        channel_div,
        current_value: initial_value,
        pos: 7,
        values: &mut values,
        x_pos: start_ch,
    };
    state.push_div();

    // Exclude trailing 3-byte checksum before delta decoding, and stop when fewer than 2 bytes
    // remain (`pos < pkt.len() - 4`, matching `Main.java` `while (i11 < bArr.length - 4)`) so a
    // trailing 1-byte pad before the checksum is never misinterpreted as a 24-bit delta header.
    let body_end = pkt.len().saturating_sub(3).max(7);
    let body = pkt.get(..body_end)?;

    while state.pos.saturating_add(1) < body.len() {
        let header = *body.get(state.pos)?;
        state.pos = state.pos.saturating_add(1);

        let (point_type, point_amount) = if header == 0 {
            (4_u8, 1_usize)
        } else {
            let raw_amount = usize::from(header & 0x3F_u8);
            // Bottom 6 bits encode 1..=63, with 0 meaning 64 (`API.md` §4.4.2).
            let amount = if raw_amount == 0 { 64 } else { raw_amount };
            (header >> 6_u8, amount)
        };

        if state
            .decode_delta_block(body, point_type, point_amount)
            .is_none()
        {
            break;
        }
    }

    let end_ch = state.x_pos.min(NUM_CHANNELS);
    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        end_ch,
        start_ch,
        values,
    })
}

fn push_linear_points(
    values: &mut Vec<f64>,
    cur_ch: &mut usize,
    raw: u16,
    channel_div: usize,
) -> bool {
    let scaled = (unpack_value(raw) / usize_to_f64(channel_div)).max(0.0_f64);
    for _ in 0..channel_div {
        if *cur_ch >= NUM_CHANNELS {
            return false;
        }
        values.push(scaled);
        *cur_ch = cur_ch.saturating_add(1);
    }
    true
}

fn decode_linear_sync_point_pair(
    pkt: &[u8],
    pos: &mut usize,
    body_end: usize,
    point_size: u8,
    channel_div: usize,
    values: &mut Vec<f64>,
    cur_ch: &mut usize,
) -> bool {
    match point_size {
        0 => {
            let Some(&byte) = pkt.get(*pos) else {
                return false;
            };
            *pos = pos.saturating_add(1);
            push_linear_points(values, cur_ch, u16::from(byte >> 4_u8), channel_div)
                && push_linear_points(values, cur_ch, u16::from(byte & 0x0F_u8), channel_div)
        }
        1 => {
            let Some(&byte) = pkt.get(*pos) else {
                return false;
            };
            *pos = pos.saturating_add(1);
            push_linear_points(values, cur_ch, u16::from(byte), channel_div)
        }
        2 => {
            if pos.saturating_add(2) >= body_end {
                return false;
            }
            let (Some(&b0), Some(&b1), Some(&b2)) = (
                pkt.get(*pos),
                pkt.get(pos.saturating_add(1)),
                pkt.get(pos.saturating_add(2)),
            ) else {
                return false;
            };
            *pos = pos.saturating_add(3);
            let raw1 = (u16::from(b0) << 4_u16) | u16::from(b2 >> 4_u8);
            let raw2 = (u16::from(b1) << 4_u16) | u16::from(b2 & 0x0F_u8);
            push_linear_points(values, cur_ch, raw1, channel_div)
                && push_linear_points(values, cur_ch, raw2, channel_div)
        }
        _ => {
            if pos.saturating_add(1) >= body_end {
                return false;
            }
            let (Some(&hi), Some(&lo)) = (pkt.get(*pos), pkt.get(pos.saturating_add(1))) else {
                return false;
            };
            *pos = pos.saturating_add(2);
            push_linear_points(values, cur_ch, u16::from_be_bytes([hi, lo]), channel_div)
        }
    }
}

/// Decodes a `100..=147` (`0x64..=0x93`) packed linear spectrum sync packet (`Main.java:4200-4366`).
#[must_use]
pub fn decode_linear_sync_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    let pkt = strip_optional_delimiter(data).unwrap_or(data);
    if pkt.len() < 6 {
        return None;
    }
    let opcode = *pkt.get(1)?;
    let (channel_div, offset) = match opcode {
        100..=115 => (1_usize, opcode.saturating_sub(100)),
        116..=131 => (3_usize, opcode.saturating_sub(116)),
        132..=147 => (9_usize, opcode.saturating_sub(132)),
        _ => return None,
    };
    let coord_size = offset / 4;
    let point_size = offset % 4;
    let body_end = pkt.len().saturating_sub(3);

    let (start_ch, mut pos) = if coord_size == 1 {
        if body_end < 4 {
            return None;
        }
        (
            usize::from(u16::from_le_bytes([*pkt.get(2)?, *pkt.get(3)?])),
            4_usize,
        )
    } else {
        if body_end < 3 {
            return None;
        }
        (usize::from(*pkt.get(2)?).saturating_mul(9), 3_usize)
    };
    if start_ch >= NUM_CHANNELS {
        return None;
    }

    let mut values = Vec::new();
    let mut cur_ch = start_ch;
    while pos < body_end
        && cur_ch < NUM_CHANNELS
        && decode_linear_sync_point_pair(
            pkt,
            &mut pos,
            body_end,
            point_size,
            channel_div,
            &mut values,
            &mut cur_ch,
        )
    {}

    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        end_ch: cur_ch,
        start_ch,
        values,
    })
}

/// Decodes a `148..=171` (`0x94..=0xAB`) live single-channel sparse spectrum update packet (`Main.java:4368-4441`).
#[must_use]
pub fn decode_sparse_channel_spectrum_packet(data: &[u8]) -> Option<Vec<SparseSpectrumEntry>> {
    let pkt = strip_optional_delimiter(data).unwrap_or(data);
    if pkt.len() < 6 {
        return None;
    }
    let opcode = *pkt.get(1)?;
    let (channel_div, offset) = match opcode {
        148..=155 => (1_usize, opcode.saturating_sub(148)),
        156..=163 => (3_usize, opcode.saturating_sub(156)),
        164..=171 => (9_usize, opcode.saturating_sub(164)),
        _ => return None,
    };
    let coord_size = offset / 2;
    let point_size = offset % 2;
    let body_end = pkt.len().saturating_sub(3);

    let mut pos = 2_usize;
    let mut entries = Vec::new();
    while pos < body_end {
        let start_ch = if coord_size == 1 {
            if pos.saturating_add(1) >= body_end {
                break;
            }
            let lo = *pkt.get(pos)?;
            let hi = *pkt.get(pos.saturating_add(1))?;
            pos = pos.saturating_add(2);
            usize::from(u16::from_le_bytes([lo, hi]))
        } else {
            let ch_byte = *pkt.get(pos)?;
            pos = pos.saturating_add(1);
            usize::from(ch_byte).saturating_mul(9)
        };
        if pos >= body_end || start_ch.saturating_add(channel_div) > NUM_CHANNELS {
            break;
        }
        let raw = if point_size == 0 {
            let raw_val = u16::from(*pkt.get(pos)?);
            pos = pos.saturating_add(1);
            raw_val
        } else {
            if pos.saturating_add(1) >= body_end {
                break;
            }
            let lo = *pkt.get(pos)?;
            let hi = *pkt.get(pos.saturating_add(1))?;
            pos = pos.saturating_add(2);
            u16::from_le_bytes([lo, hi])
        };
        let scaled_value = (unpack_value(raw) / usize_to_f64(channel_div)).max(0.0_f64);
        entries.push(SparseSpectrumEntry {
            channel_div,
            scaled_value,
            start_ch,
        });
    }

    if entries.is_empty() {
        None
    } else {
        Some(entries)
    }
}
