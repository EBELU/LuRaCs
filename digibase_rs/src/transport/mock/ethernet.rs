//! Stateful in-memory Ethernet simulator for `digiBASE-E`.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use super::codec::{read_i32_be, read_u16_be, read_u16_le, read_u32_le, write_c_str, write_slice};
use crate::error::{DigiBaseError, Result};
use crate::transport::{BoxFuture, DISCOVERY_REPLY_LEN, EthernetTransport};
use crate::types::RetryPolicy;

/// Wire-level record of a single [`EthernetTransport::mm_cmd`] call captured by
/// [`MockEthernetTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedEthernetExchange {
    /// Big-endian `wCmdID` opcode sent in bytes `0..2`.
    pub cmd_id: u16,
    /// Exact response length requested in bytes `4..6`.
    pub expected_rx_len: usize,
    /// Outbound payload bytes following the 6-byte `MMCmd` header.
    pub payload: Vec<u8>,
    /// Retry safety policy supplied by the caller.
    pub retry: RetryPolicy,
    /// Exact reply bytes returned by the simulator.
    pub rx: Vec<u8>,
    /// Optional per-command timeout override supplied by the caller.
    pub timeout_override: Option<Duration>,
}

/// Stateful in-memory hardware simulator for Ethernet `digiBASE-E`.
///
/// Models the complete register bank (`0x0000..0x351A`), memory engine (`0x3400..0x3418`),
/// HV DAC/telemetry (`0x003B`, `0x0076`, `0x0077`), detector & PCB temperature (`0x00FC`,
/// `0x01F4`), `ShowStat` (`0x0093`), `SHOW_VERSION` (`0x009E`), `MMGetData` (`0x00BB` for PHA,
/// List FIFO with live `0x351A` halfword count, and `InSight`), flash key/value staging (`0x002C`,
/// `0x0067`, `0x2AFB`, `0x2AFD`), FPGA health/recovery (`0x2AFA`, `0x2713`), `GetDeviceInfo`
/// (`0x2714`), and `DDCmd0`/`DDCmd1` passthrough opcodes.
#[derive(Debug)]
pub struct MockEthernetTransport {
    det_temp_raw: u32,
    device_name: String,
    exchanges: Vec<RecordedEthernetExchange>,
    flash_commit_count: usize,
    flash_params: HashMap<String, String>,
    fpga_recovery_count: usize,
    fpga_status: u16,
    hv_actual_raw: u32,
    hv_dac: u16,
    hv_enabled: bool,
    insight_buffer: Vec<u32>,
    list_fifo: VecDeque<u32>,
    mac_address: [u8; 6],
    next_errors: VecDeque<DigiBaseError>,
    pcb_temp_raw: u16,
    peer: String,
    pha_memory: Vec<u32>,
    regs_u16: HashMap<u16, u16>,
    regs_u32: HashMap<u16, u32>,
    sample_threshold: i32,
    sample_threshold_enabled: bool,
    version_string: String,
}

impl Default for MockEthernetTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl MockEthernetTransport {
    fn apply_set_reg_u16(&mut self, addr: u16, val: u16) {
        self.regs_u16.insert(addr, val);
        match addr {
            0x0000 => {
                if (val & 0x0004) != 0 {
                    self.list_fifo.clear();
                    self.sync_list_fifo_reg();
                }
            }
            0x0020 => {
                if val == 0 {
                    self.hv_enabled = false;
                }
            }
            0x3002 => self.mirror_control_to_status(val),
            0x310A => {
                if val == 1 {
                    let off = self.reg_u16(0x3102);
                    self.regs_u16.insert(0x310C, off);
                    let fg = self.reg_u32(0x3106);
                    self.regs_u32.insert(0x3110, fg);
                }
            }
            0x3200 => {
                if (val & 0x0040) != 0 {
                    let lt = self.reg_u32(0x3224);
                    let rt = self.reg_u32(0x3228);
                    self.regs_u32.insert(0x3218, lt);
                    self.regs_u32.insert(0x321C, rt);
                }
            }
            0x3400 => self.execute_memory_engine(val),
            _ => {}
        }
    }

    /// Clears the recorded exchange log.
    pub fn clear_exchanges(&mut self) {
        self.exchanges.clear();
    }

    /// Returns all completed `MMCmd` exchanges recorded by this mock.
    #[must_use]
    pub fn exchanges(&self) -> &[RecordedEthernetExchange] {
        &self.exchanges
    }

    fn execute_memory_engine(&mut self, op: u16) {
        let operand = self.reg_u32(0x3410);
        let start = usize::try_from(self.reg_u32(0x3414)).unwrap_or(usize::MAX);
        let count = usize::try_from(self.reg_u32(0x3418)).unwrap_or(usize::MAX);
        let end = start.saturating_add(count).min(self.pha_memory.len());
        if let Some(slice) = self.pha_memory.get_mut(start..end) {
            match op {
                6 => {
                    for slot in slice {
                        *slot |= operand;
                    }
                }
                7 => {
                    for slot in slice {
                        *slot &= operand;
                    }
                }
                _ => {}
            }
        }
        self.regs_u16.insert(0x3404, 0);
    }

    /// Returns how many times `0x2AFB` (flash commit) has been executed.
    #[must_use]
    pub const fn flash_commit_count(&self) -> usize {
        self.flash_commit_count
    }

    /// Returns the map of staged/stored flash key-value parameters (`0x002C` / `0x0067`).
    #[must_use]
    pub const fn flash_params(&self) -> &HashMap<String, String> {
        &self.flash_params
    }

    /// Returns how many times `0x2713` (FPGA recovery) has been executed.
    #[must_use]
    pub const fn fpga_recovery_count(&self) -> usize {
        self.fpga_recovery_count
    }

    fn handle_mm_cmd(
        &mut self,
        cmd_id: u16,
        payload: &[u8],
        expected_rx_len: usize,
    ) -> Result<Vec<u8>> {
        let mut rx = vec![0_u8; expected_rx_len];

        match cmd_id {
            600..=603 => self.handle_mm_cmd_reg(cmd_id, payload, &mut rx)?,
            0x00BB => self.handle_mm_cmd_data(payload, &mut rx)?,
            0x003B | 0x0052 | 0x0076 | 0x0077 | 0x0093 | 0x0097 | 0x009E | 0x00FC | 0x01F4 => {
                self.handle_mm_cmd_telemetry(cmd_id, payload, &mut rx)?;
            }
            0x002C | 0x0067 | 0x2713 | 0x2714 | 0x2AFA | 0x2AFB | 0x2AFD => {
                self.handle_mm_cmd_flash_fpga(cmd_id, payload, &mut rx)?;
            }
            _ => {
                // Passthrough DDCmd0 / DDCmd1: returns zeroed [errMac=0, errMic=0, ...]
            }
        }

        Ok(rx)
    }

    fn handle_mm_cmd_data(&mut self, payload: &[u8], rx: &mut [u8]) -> Result<()> {
        // MMGetData: TX [0, 0, start_le: u16, count_le: u16], RX count * 4 B LE u32
        if payload.len() != 6 {
            return Err(DigiBaseError::Protocol(format!(
                "MMGetData (0x00BB) expected 6-byte payload, got {}",
                payload.len()
            )));
        }
        let start = usize::from(read_u16_le(payload, 2).unwrap_or(0));
        let count = usize::from(read_u16_le(payload, 4).unwrap_or(0));
        let status = self.reg_u16(0x3000);
        let words_to_write = count.min(rx.len() / 4);

        if (status & 0x0008) != 0 {
            // List mode FIFO drain
            for chunk in rx.chunks_exact_mut(4).take(words_to_write) {
                let word = self.list_fifo.pop_front().unwrap_or(0);
                chunk.copy_from_slice(&word.to_le_bytes());
            }
            self.sync_list_fifo_reg();
        } else if (status & 0x0004) != 0 {
            // InSight / Sample buffer
            for (idx, chunk) in rx.chunks_exact_mut(4).take(words_to_write).enumerate() {
                let word = self
                    .insight_buffer
                    .get(start.saturating_add(idx))
                    .copied()
                    .unwrap_or(0);
                chunk.copy_from_slice(&word.to_le_bytes());
            }
        } else {
            // PHA spectrum memory
            for (idx, chunk) in rx.chunks_exact_mut(4).take(words_to_write).enumerate() {
                let word = self
                    .pha_memory
                    .get(start.saturating_add(idx))
                    .copied()
                    .unwrap_or(0);
                chunk.copy_from_slice(&word.to_le_bytes());
            }
        }
        Ok(())
    }

    fn handle_mm_cmd_flash_fpga(
        &mut self,
        cmd_id: u16,
        payload: &[u8],
        rx: &mut [u8],
    ) -> Result<()> {
        match cmd_id {
            0x002C => {
                // Stage flash key/val: payload = key\0 + val\0
                let mut parts = payload.split(|&byte| byte == 0);
                let key = parts
                    .next()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                    .unwrap_or_default();
                let val = parts
                    .next()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                    .unwrap_or_default();
                if !key.is_empty() {
                    self.flash_params.insert(key, val);
                }
            }
            0x0067 => {
                // Query flash string: payload = key\0, RX [errMac, errMic, val\0...]
                let key_bytes = payload.split(|&byte| byte == 0).next().unwrap_or(&[]);
                let key = String::from_utf8_lossy(key_bytes);
                if let Some(max_copy) = rx.len().checked_sub(3) {
                    if let Some(val) = self.flash_params.get(key.as_ref()) {
                        write_c_str(rx, 2, max_copy, val);
                    }
                }
            }
            0x2713 => {
                // FPGA recovery
                self.fpga_status = 0;
                self.fpga_recovery_count = self.fpga_recovery_count.saturating_add(1);
            }
            0x2714 => {
                // 104-byte DeviceInfo block
                Self::require_rx_len("GetDeviceInfo (0x2714)", DISCOVERY_REPLY_LEN, rx.len())?;
                write_c_str(rx, 10, 15, &self.device_name);
                write_slice(rx, 26, &self.mac_address);
            }
            0x2AFA => {
                // FPGA health check
                if rx.len() == 1 {
                    if let Some(first) = rx.get_mut(0) {
                        *first = u8::try_from(self.fpga_status & 0xFF).unwrap_or(0);
                    }
                } else if rx.len() >= 2 {
                    write_slice(rx, 0, &self.fpga_status.to_le_bytes());
                }
            }
            0x2AFB => {
                // Flash commit
                self.flash_commit_count = self.flash_commit_count.saturating_add(1);
            }
            0x2AFD => {
                // Reset app data
                self.flash_params.clear();
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_mm_cmd_reg(&mut self, cmd_id: u16, payload: &[u8], rx: &mut [u8]) -> Result<()> {
        match cmd_id {
            600 => {
                // ReadReg: TX [addr_be: u16], RX 26 B ([0, 0, val_le: u16, ...])
                Self::require_rx_len("ReadReg (600)", 26, rx.len())?;
                let Some(addr) = read_u16_be(payload, 0).filter(|_| payload.len() == 2) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "ReadReg (600) expected 2-byte payload, got {}",
                        payload.len()
                    )));
                };
                let val = self.reg_u16(addr);
                write_slice(rx, 2, &val.to_le_bytes());
            }
            601 => {
                // SetReg: TX [addr_be: u16, val_le: u16], RX 26 B
                Self::require_rx_len("SetReg (601)", 26, rx.len())?;
                let (Some(addr), Some(val)) = (
                    read_u16_be(payload, 0).filter(|_| payload.len() == 4),
                    read_u16_le(payload, 2),
                ) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "SetReg (601) expected 4-byte payload, got {}",
                        payload.len()
                    )));
                };
                self.apply_set_reg_u16(addr, val);
            }
            602 => {
                // ReadRegL: TX [addr_be: u16], RX 24 B ([0, 0, val_le: u32, ...])
                Self::require_rx_len("ReadRegL (602)", 24, rx.len())?;
                let Some(addr) = read_u16_be(payload, 0).filter(|_| payload.len() == 2) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "ReadRegL (602) expected 2-byte payload, got {}",
                        payload.len()
                    )));
                };
                let val = self.reg_u32(addr);
                write_slice(rx, 2, &val.to_le_bytes());
            }
            603 => {
                // SetRegL: TX [addr_be: u16, val_le: u32], RX 24 B
                Self::require_rx_len("SetRegL (603)", 24, rx.len())?;
                let (Some(addr), Some(val)) = (
                    read_u16_be(payload, 0).filter(|_| payload.len() == 6),
                    read_u32_le(payload, 2),
                ) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "SetRegL (603) expected 6-byte payload, got {}",
                        payload.len()
                    )));
                };
                self.regs_u32.insert(addr, val);
                if addr == 0x3102 {
                    self.regs_u16
                        .insert(0x3102, u16::try_from(val & 0xFFFF).unwrap_or(0));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_mm_cmd_telemetry(
        &mut self,
        cmd_id: u16,
        payload: &[u8],
        rx: &mut [u8],
    ) -> Result<()> {
        match cmd_id {
            0x003B => {
                // SetHV: TX [dac_be: u16], RX 2 B
                let Some(dac) = read_u16_be(payload, 0).filter(|_| payload.len() == 2) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "SetHV (0x003B) expected 2-byte payload, got {}",
                        payload.len()
                    )));
                };
                self.hv_dac = dac;
                self.hv_enabled = dac > 0;
            }
            0x0076 => {
                // GetHVEnb: RX 24 B, rx[2..6] u32 != 0 means HV enabled
                Self::require_rx_len("GetHVEnb (0x0076)", 24, rx.len())?;
                write_slice(rx, 2, &u32::from(self.hv_enabled).to_be_bytes());
            }
            0x0077 => {
                // GetHV: RX 24 B, rx[2..6] BE u32
                Self::require_rx_len("GetHV (0x0077)", 24, rx.len())?;
                write_slice(rx, 2, &self.hv_actual_raw.to_be_bytes());
            }
            0x00FC => {
                // GetDetTemperature: RX 24 B, rx[2..6] BE u32
                Self::require_rx_len("GetDetTemperature (0x00FC)", 24, rx.len())?;
                write_slice(rx, 2, &self.det_temp_raw.to_be_bytes());
            }
            0x01F4 => {
                // GetPCBTemp: RX 2 B LE u16
                Self::require_rx_len("GetPCBTemp (0x01F4)", 2, rx.len())?;
                write_slice(rx, 0, &self.pcb_temp_raw.to_le_bytes());
            }
            0x0093 => {
                // ShowStat: RX 24 B
                // rx[2..6] = lt_le (10 ms), rx[6..10] = rt_le (10 ms),
                // rx[10..14] = status_le where (status >> 16): b0 active, b1 HV enb, b2 InSight, b3 List
                Self::require_rx_len("ShowStat (0x0093)", 24, rx.len())?;
                write_slice(rx, 2, &self.reg_u32(0x3218).to_le_bytes());
                write_slice(rx, 6, &self.reg_u32(0x321C).to_le_bytes());
                let reg_status = self.reg_u16(0x3000);
                let mut flags: u16 = reg_status & 0x000D; // b0 active, b2 InSight, b3 List
                if self.hv_enabled {
                    flags |= 0x0002;
                }
                let packed = u32::from(flags) << 16_u32;
                write_slice(rx, 10, &packed.to_le_bytes());
            }
            0x0052 => {
                // SET_THRESHOLD_SAMPLE: TX [val_be: i32/u32], RX 2 B [errMac, errMic]
                let Some(raw) = read_i32_be(payload, 0).filter(|_| payload.len() == 4) else {
                    return Err(DigiBaseError::Protocol(format!(
                        "SetThresholdSample (0x0052) expected 4-byte payload, got {}",
                        payload.len()
                    )));
                };
                self.sample_threshold = raw;
                self.sample_threshold_enabled = true;
            }
            0x0097 => {
                // SHOW_THRESHOLD_SAMPLE (DDQuery2Int): RX 10 B [errMac, errMic, enable_be: u32, thresh_be: i32]
                if rx.len() >= 10 {
                    write_slice(
                        rx,
                        2,
                        &u32::from(self.sample_threshold_enabled).to_be_bytes(),
                    );
                    write_slice(rx, 6, &self.sample_threshold.to_be_bytes());
                }
            }
            0x009E => {
                // SHOW_VERSION: RX [errMac, errMic, NUL-terminated ASCII]
                if let Some(max_copy) = rx.len().checked_sub(3) {
                    write_c_str(rx, 2, max_copy, &self.version_string);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the last HV DAC value written via `0x003B` (`SetHV`).
    #[must_use]
    pub const fn hv_dac(&self) -> u16 {
        self.hv_dac
    }

    /// Queues an error to be returned by the next [`EthernetTransport::mm_cmd`] call.
    pub fn inject_next_error(&mut self, err: DigiBaseError) {
        self.next_errors.push_back(err);
    }

    /// Returns the number of unread 32-bit words remaining in the List Mode FIFO.
    #[must_use]
    pub fn list_fifo_len(&self) -> usize {
        self.list_fifo.len()
    }

    fn mirror_control_to_status(&mut self, val: u16) {
        // Mirror start (b0), Sample (b1 -> status b2), List (b2 -> status b3) into 0x3000.
        let mut status = self.reg_u16(0x3000) & !0x000D;
        if (val & 0x0001) != 0 {
            status |= 0x0001;
        }
        if (val & 0x0002) != 0 {
            status |= 0x0004;
        }
        if (val & 0x0004) != 0 {
            status |= 0x0008;
        }
        self.regs_u16.insert(0x3000, status);
    }

    /// Creates a new [`MockEthernetTransport`] initialized to factory register defaults.
    #[must_use]
    pub fn new() -> Self {
        let mut regs_u16 = HashMap::new();
        regs_u16.insert(0x0000, 0x0000);
        regs_u16.insert(0x0020, 0x0000);
        regs_u16.insert(0x010E, 0x0F58);
        regs_u16.insert(0x0110, 0x0000);
        regs_u16.insert(0x0204, 0x0F3C);
        regs_u16.insert(0x0206, 0x0019); // Rise time = 1.00 us (25 * 0.04 us)
        regs_u16.insert(0x0208, 0x0028); // Rise + Flat = 1.60 us (flat = 0.60 us)
        regs_u16.insert(0x0FFF, 0x0001); // FPGA version
        regs_u16.insert(0x2300, 0x0000);
        regs_u16.insert(0x2302, 0x0000);
        regs_u16.insert(0x230C, 0x0000);
        regs_u16.insert(0x2320, 0x0000); // PUR off
        regs_u16.insert(0x3000, 0x0000); // Status: stopped, PHA
        regs_u16.insert(0x3002, 0x1000); // Control: gate None
        regs_u16.insert(0x3004, 0x0000);
        regs_u16.insert(0x3008, 0x0000);
        regs_u16.insert(0x3100, 0x0004); // ConvGain = 2048 ch
        regs_u16.insert(0x3102, 0x0000);
        regs_u16.insert(0x310A, 0x0000);
        regs_u16.insert(0x310C, 0x0000);
        regs_u16.insert(0x3114, 0x0014); // LLD = 20
        regs_u16.insert(0x3118, 0x07FF); // ULD = 2047
        regs_u16.insert(0x3200, 0x0000);
        regs_u16.insert(0x320A, 0x0000);
        regs_u16.insert(0x3212, 0x0000);
        regs_u16.insert(0x3214, 0x0000);
        regs_u16.insert(0x3216, 0x0000);
        regs_u16.insert(0x3302, 0x0000);
        regs_u16.insert(0x3304, 0x0000);
        regs_u16.insert(0x3306, 0x0000);
        regs_u16.insert(0x3322, 0x0000);
        regs_u16.insert(0x3324, 0x0000);
        regs_u16.insert(0x3326, 0x0000);
        regs_u16.insert(0x3400, 0x0000);
        regs_u16.insert(0x3404, 0x0000); // Memory engine idle

        let mut regs_u32 = HashMap::new();
        regs_u32.insert(0x0100, 0);
        regs_u32.insert(0x3106, 0x0042_12C0); // Fine gain = 1.000
        regs_u32.insert(0x3110, 0x0042_12C0);
        regs_u32.insert(0x3202, 0);
        regs_u32.insert(0x3206, 0);
        regs_u32.insert(0x320E, 0);
        regs_u32.insert(0x3218, 0);
        regs_u32.insert(0x321C, 0);
        regs_u32.insert(0x3224, 0);
        regs_u32.insert(0x3228, 0);
        regs_u32.insert(0x3232, 0);
        regs_u32.insert(0x3410, 0);
        regs_u32.insert(0x3414, 0);
        regs_u32.insert(0x3418, 0);
        regs_u32.insert(0x351A, 0);

        let mut flash_params = HashMap::new();
        flash_params.insert("SerialNum".to_owned(), "MOCK-DBE-0001".to_owned());
        flash_params.insert("HV_TARG".to_owned(), "0".to_owned());
        flash_params.insert("GATE_SETTING".to_owned(), "0".to_owned());
        flash_params.insert("ROIINTEG_PRESET".to_owned(), "0".to_owned());

        Self {
            det_temp_raw: 0,
            device_name: "DIGIBASEE".to_owned(),
            exchanges: Vec::new(),
            flash_commit_count: 0,
            flash_params,
            fpga_recovery_count: 0,
            fpga_status: 0,
            hv_actual_raw: 0,
            hv_dac: 0,
            hv_enabled: false,
            insight_buffer: vec![0_u32; 1024],
            list_fifo: VecDeque::new(),
            mac_address: [0x00, 0x0A, 0x2D, 0x00, 0x00, 0x01],
            next_errors: VecDeque::new(),
            pcb_temp_raw: 0,
            peer: "mock-digibase-e:41598".to_owned(),
            pha_memory: vec![0_u32; 8192],
            regs_u16,
            regs_u32,
            sample_threshold: 0,
            sample_threshold_enabled: false,
            version_string: "DBAE-001".to_owned(),
        }
    }

    /// Returns the simulated PHA spectrum memory (8,192 channels covering View 0 and View 1).
    #[must_use]
    pub fn pha_memory(&self) -> &[u32] {
        &self.pha_memory
    }

    /// Appends raw 32-bit List Mode words and updates register `0x351A` (halfword count).
    pub fn push_list_words(&mut self, words: &[u32]) {
        self.list_fifo.extend(words.iter().copied());
        self.sync_list_fifo_reg();
    }

    /// Reads a simulated 16-bit register (returns `0` if uninitialized).
    #[must_use]
    pub fn reg_u16(&self, addr: u16) -> u16 {
        if let Some(&val) = self.regs_u16.get(&addr) {
            return val;
        }
        // Support 16-bit access to split 32-bit fine-gain registers (0x3106 / 0x3108).
        if addr == 0x3106 {
            return u16::try_from(self.reg_u32(0x3106) & 0xFFFF).unwrap_or(0);
        }
        if addr == 0x3108 {
            return u16::try_from((self.reg_u32(0x3106) >> 16_u32) & 0xFFFF).unwrap_or(0);
        }
        0
    }

    /// Reads a simulated 32-bit register (returns `0` if uninitialized).
    #[must_use]
    pub fn reg_u32(&self, addr: u16) -> u32 {
        if addr == 0x351A {
            return u32::try_from(self.list_fifo.len().saturating_mul(2)).unwrap_or(u32::MAX);
        }
        self.regs_u32.get(&addr).copied().unwrap_or(0)
    }

    fn require_rx_len(cmd_name: &str, expected: usize, actual: usize) -> Result<()> {
        if actual != expected {
            return Err(DigiBaseError::Protocol(format!(
                "{cmd_name} requires expected_rx_len == {expected}, got {actual}"
            )));
        }
        Ok(())
    }

    /// Sets the raw big-endian ADC count returned by `0x00FC` (`GetDetTemperature`).
    pub const fn set_det_temp_raw(&mut self, raw: u32) {
        self.det_temp_raw = raw;
    }

    /// Sets the ASCII device name returned in `0x2714` bytes `10..26`.
    pub fn set_device_name<Name: Into<String>>(&mut self, name: Name) {
        self.device_name = name.into();
    }

    /// Inserts or updates a flash key-value parameter directly (test setup helper).
    pub fn set_flash_param<Key: Into<String>, Value: Into<String>>(
        &mut self,
        key: Key,
        value: Value,
    ) {
        self.flash_params.insert(key.into(), value.into());
    }

    /// Sets the FPGA health status returned by `0x2AFA` (`0` = healthy, non-zero = damaged).
    pub const fn set_fpga_status(&mut self, status: u16) {
        self.fpga_status = status;
    }

    /// Sets the raw big-endian ADC count returned by `0x0077` (`GetHV`).
    pub const fn set_hv_actual_raw(&mut self, raw: u32) {
        self.hv_actual_raw = raw;
    }

    /// Sets whether HV is reported enabled (`0x0076` and `0x0093`).
    pub const fn set_hv_enabled(&mut self, enabled: bool) {
        self.hv_enabled = enabled;
    }

    /// Loads up to 1,024 raw `InSight` waveform words and sets `0x3000` bit 4 (`0x10` ready).
    pub fn set_insight_buffer(&mut self, words: &[u32]) {
        self.insight_buffer.fill(0);
        let count = words.len().min(self.insight_buffer.len());
        if let (Some(dst), Some(src)) = (self.insight_buffer.get_mut(..count), words.get(..count)) {
            dst.copy_from_slice(src);
        }
        let status = self.reg_u16(0x3000) | 0x0010;
        self.regs_u16.insert(0x3000, status);
    }

    /// Sets the 6-byte MAC address returned in `0x2714` (`GetDeviceInfo`).
    pub const fn set_mac_address(&mut self, mac: [u8; 6]) {
        self.mac_address = mac;
    }

    /// Sets the raw little-endian 16-bit sensor reading returned by `0x01F4` (`GetPCBTemp`).
    pub const fn set_pcb_temp_raw(&mut self, raw: u16) {
        self.pcb_temp_raw = raw;
    }

    /// Sets the 32-bit word (31-bit count + bit-31 ROI flag) at `channel` in PHA memory.
    pub fn set_pha_channel(&mut self, channel: usize, word: u32) {
        if let Some(slot) = self.pha_memory.get_mut(channel) {
            *slot = word;
        }
    }

    /// Writes a simulated 16-bit register directly (test setup helper).
    pub fn set_reg_u16(&mut self, addr: u16, val: u16) {
        self.regs_u16.insert(addr, val);
    }

    /// Writes a simulated 32-bit register directly (test setup helper).
    pub fn set_reg_u32(&mut self, addr: u16, val: u32) {
        self.regs_u32.insert(addr, val);
    }

    /// Sets the firmware version string returned by `0x009E` (`SHOW_VERSION`).
    pub fn set_version_string<Version: Into<String>>(&mut self, version: Version) {
        self.version_string = version.into();
    }

    fn sync_list_fifo_reg(&mut self) {
        let halfwords = u32::try_from(self.list_fifo.len().saturating_mul(2)).unwrap_or(u32::MAX);
        self.regs_u32.insert(0x351A, halfwords);
    }

    /// Overrides the reported peer description string.
    #[must_use]
    pub fn with_peer<Peer: Into<String>>(mut self, peer: Peer) -> Self {
        self.peer = peer.into();
        self
    }
}

impl EthernetTransport for MockEthernetTransport {
    fn mm_cmd<'fut>(
        &'fut mut self,
        cmd_id: u16,
        payload: &'fut [u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
        timeout_override: Option<Duration>,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            if let Some(err) = self.next_errors.pop_front() {
                return Err(err);
            }
            let rx = self.handle_mm_cmd(cmd_id, payload, expected_rx_len)?;
            self.exchanges.push(RecordedEthernetExchange {
                cmd_id,
                expected_rx_len,
                payload: payload.to_vec(),
                retry,
                rx: rx.clone(),
                timeout_override,
            });
            Ok(rx)
        })
    }

    fn peer_description(&self) -> String {
        self.peer.clone()
    }
}
