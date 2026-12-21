//! Stateful in-memory USB simulator for `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`).

use std::collections::VecDeque;

use crate::error::{DigiBaseError, Result};
use crate::transport::{BoxFuture, DigiBaseUsbVariant, UsbFraming, UsbPipe, UsbTransport};

/// Wire-level record of a single [`UsbTransport::exchange`] call captured by [`MockUsbTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedUsbExchange {
    /// Framing rule selected by the caller.
    pub framing: UsbFraming,
    /// Bulk pipe pair selected by the caller.
    pub pipe: UsbPipe,
    /// Raw inbound reply bytes returned by the simulator.
    pub rx: Vec<u8>,
    /// Raw outbound payload bytes.
    pub tx: Vec<u8>,
}

/// Stateful in-memory hardware simulator for USB `digiBASE` (`PID 0x000F`) and `digiBASE-RH`
/// (`PID 0x001F`).
///
/// Faithfully models every opcode in `docs/architecture/digibase-protocol.md` §2.1–§2.4,
/// including opposite `IsFPGAConfigured` (`0x06`) polarity between Standard (`rx[0] == 1`) and
/// RH (`rx[0] == 0`), `InitFPGA` (`0x04`) / `LoadFPGA` (`0x05`) header validation, automatic
/// strobe-bit clearing on `SetHardwareState` (`0x00`), read-only hardware field preservation,
/// 10-bit `HVActual` latching on `Control2` bit 2, PHA/List readout (`0x80`), `InSight` readout
/// (`0x03`), and RH-only opcodes (`0x04` HS `ClearData`, `0x11`, `0x12`, `0x13`).
#[derive(Debug)]
pub struct MockUsbTransport {
    exchanges: Vec<RecordedUsbExchange>,
    firmware_version: u32,
    fpga_bitstream_received: Vec<u8>,
    fpga_configured: bool,
    fpga_hardware_reset_count: usize,
    fpga_init_armed: bool,
    hardware_state: [u8; 80],
    hv_actual_override: Option<u16>,
    insight_waveform: Vec<u32>,
    list_fifo: VecDeque<u32>,
    next_errors: VecDeque<DigiBaseError>,
    pha_memory: Vec<u32>,
    serial: String,
    seu_status: u8,
    variant: DigiBaseUsbVariant,
}

impl MockUsbTransport {
    /// Clears the recorded exchange log.
    pub fn clear_exchanges(&mut self) {
        self.exchanges.clear();
    }

    /// Returns all completed wire exchanges recorded by this mock.
    #[must_use]
    pub fn exchanges(&self) -> &[RecordedUsbExchange] {
        &self.exchanges
    }

    /// Returns the concatenated `.rbf` bitstream bytes uploaded via `LoadFPGA` (`0x05`).
    #[must_use]
    pub fn fpga_bitstream_received(&self) -> &[u8] {
        &self.fpga_bitstream_received
    }

    /// Returns how many times RH `HardwareResetFPGA` (`0x11`) was invoked.
    #[must_use]
    pub const fn fpga_hardware_reset_count(&self) -> usize {
        self.fpga_hardware_reset_count
    }

    fn handle_clear_data_std(&mut self, pipe: UsbPipe, tx: &[u8]) -> Result<Vec<u8>> {
        if self.variant != DigiBaseUsbVariant::Standard {
            return Err(DigiBaseError::UnsupportedFeature {
                model: "digiBASE-RH",
                feature: "Standard ClearData (0x02)",
            });
        }
        if pipe != UsbPipe::FullSpeed {
            return Err(DigiBaseError::Protocol(
                "Standard ClearData (0x02) must use FullSpeed pipe".to_owned(),
            ));
        }
        if tx.len() != 4097 {
            return Err(DigiBaseError::Protocol(format!(
                "Standard ClearData (0x02) expected 4097 bytes, got {}",
                tx.len()
            )));
        }
        if let Some(body) = tx.get(1..) {
            for (ch, chunk) in body.chunks_exact(4).enumerate() {
                if let (Some(slot), Ok(arr)) = (self.pha_memory.get_mut(ch), chunk.try_into()) {
                    *slot = u32::from_le_bytes(arr);
                }
            }
        }
        self.list_fifo.clear();
        Ok(vec![0x01])
    }

    fn handle_exchange(
        &mut self,
        pipe: UsbPipe,
        _framing: UsbFraming,
        tx: &[u8],
        max_rx_len: usize,
    ) -> Result<Vec<u8>> {
        let Some(&opcode) = tx.first() else {
            return Err(DigiBaseError::Protocol(
                "empty USB command payload".to_owned(),
            ));
        };

        let mut rx = match opcode {
            0x00 => {
                self.require_mca_pipe("SetHardwareState (0x00)", pipe)?;
                self.handle_set_hardware_state(tx)?
            }
            0x01 => {
                self.require_mca_pipe("GetHardwareState (0x01)", pipe)?;
                if tx.len() != 1 {
                    return Err(DigiBaseError::Protocol(format!(
                        "GetHardwareState (0x01) expected 1 byte, got {}",
                        tx.len()
                    )));
                }
                let mut buf = Vec::with_capacity(81);
                buf.extend_from_slice(&self.hardware_state);
                buf.push(0x01);
                buf
            }
            0x02 => self.handle_clear_data_std(pipe, tx)?,
            0x03 => {
                self.require_mca_pipe("GetInsighData (0x03)", pipe)?;
                if tx.len() != 1 {
                    return Err(DigiBaseError::Protocol(format!(
                        "GetInsighData (0x03) expected 1 byte, got {}",
                        tx.len()
                    )));
                }
                let mut buf = Vec::with_capacity(self.insight_waveform.len().saturating_mul(4));
                for &word in &self.insight_waveform {
                    buf.extend_from_slice(&word.to_le_bytes());
                }
                buf
            }
            0x04 => match pipe {
                UsbPipe::HighSpeed => self.handle_rh_hs_clear_data(tx)?,
                UsbPipe::FullSpeed => self.handle_fpga_init(tx)?,
            },
            0x05 => self.handle_fpga_load(pipe, tx)?,
            0x06 => self.handle_fpga_is_configured(pipe, tx)?,
            0x11..=0x13 => self.handle_rh_sys_opcode(opcode, pipe, tx)?,
            0x80 => self.handle_get_data(pipe, tx, max_rx_len)?,
            other => {
                return Err(DigiBaseError::Protocol(format!(
                    "unsupported USB opcode 0x{other:02X}"
                )));
            }
        };

        if rx.len() > max_rx_len {
            rx.truncate(max_rx_len);
        }
        Ok(rx)
    }

    fn handle_fpga_init(&mut self, tx: &[u8]) -> Result<Vec<u8>> {
        self.fpga_init_armed = true;
        self.fpga_configured = false;
        self.fpga_bitstream_received.clear();
        match self.variant {
            DigiBaseUsbVariant::Standard => {
                if tx.len() != 1 {
                    return Err(DigiBaseError::Protocol(format!(
                        "Standard InitFPGA (0x04) expected 1 byte, got {}",
                        tx.len()
                    )));
                }
                Ok(vec![0x01, 0x00])
            }
            DigiBaseUsbVariant::RadiationHardened => {
                if tx != [0x04, 0x00, 0x02, 0x00] {
                    return Err(DigiBaseError::Protocol(format!(
                        "RH InitFPGA (0x04) expected [04, 00, 02, 00], got {tx:02X?}"
                    )));
                }
                Ok(vec![0x00, 0x00])
            }
        }
    }

    fn handle_fpga_is_configured(&self, pipe: UsbPipe, tx: &[u8]) -> Result<Vec<u8>> {
        if pipe != UsbPipe::FullSpeed {
            return Err(DigiBaseError::Protocol(
                "IsFPGAConfigured (0x06) must use FullSpeed pipes".to_owned(),
            ));
        }
        match self.variant {
            DigiBaseUsbVariant::Standard => {
                if tx.len() != 1 {
                    return Err(DigiBaseError::Protocol(format!(
                        "Standard IsFPGAConfigured (0x06) expected 1 byte, got {}",
                        tx.len()
                    )));
                }
                Ok(vec![u8::from(self.fpga_configured), 0x00])
            }
            DigiBaseUsbVariant::RadiationHardened => {
                if tx != [0x06, 0x00, 0x02, 0x00] {
                    return Err(DigiBaseError::Protocol(format!(
                        "RH IsFPGAConfigured (0x06) expected [06, 00, 02, 00], got {tx:02X?}"
                    )));
                }
                // Opposite polarity on RH: rx[0] == 0 (errMac == 0) means configured.
                Ok(vec![u8::from(!self.fpga_configured), 0x00])
            }
        }
    }

    fn handle_fpga_load(&mut self, pipe: UsbPipe, tx: &[u8]) -> Result<Vec<u8>> {
        if pipe != UsbPipe::FullSpeed {
            return Err(DigiBaseError::Protocol(
                "LoadFPGA (0x05) must use FullSpeed pipes".to_owned(),
            ));
        }
        if !self.fpga_init_armed {
            return Err(DigiBaseError::Protocol(
                "LoadFPGA (0x05) called before InitFPGA (0x04)".to_owned(),
            ));
        }
        match self.variant {
            DigiBaseUsbVariant::Standard => {
                let chunk = tx.get(1..).unwrap_or_default();
                self.fpga_bitstream_received.extend_from_slice(chunk);
                if !self.fpga_bitstream_received.is_empty() {
                    self.fpga_configured = true;
                }
                Ok(vec![0x01])
            }
            DigiBaseUsbVariant::RadiationHardened => {
                if tx.get(0..4) != Some([0x05, 0x00, 0x02, 0x00].as_slice()) {
                    return Err(DigiBaseError::Protocol(
                        "RH LoadFPGA (0x05) requires 4-byte prefix [05, 00, 02, 00]".to_owned(),
                    ));
                }
                let chunk = tx.get(4..).unwrap_or_default();
                self.fpga_bitstream_received.extend_from_slice(chunk);
                if !self.fpga_bitstream_received.is_empty() {
                    self.fpga_configured = true;
                }
                Ok(vec![0x00, 0x00])
            }
        }
    }

    fn handle_get_data(&mut self, pipe: UsbPipe, tx: &[u8], max_rx_len: usize) -> Result<Vec<u8>> {
        self.require_mca_pipe("GetData (0x80)", pipe)?;
        if tx.len() != 1 {
            return Err(DigiBaseError::Protocol(format!(
                "GetData (0x80) expected 1 byte, got {}",
                tx.len()
            )));
        }
        let mem_size_blocks = usize::from(u16::from_le_bytes([
            self.hardware_state[72],
            self.hardware_state[73],
        ]));
        let mem_start_blocks = usize::from(u16::from_le_bytes([
            self.hardware_state[74],
            self.hardware_state[75],
        ]));
        let max_words = mem_size_blocks.saturating_mul(16).min(max_rx_len / 4);

        if (self.hardware_state[0] & 0x01) != 0 {
            // PHA mode
            let start_word = mem_start_blocks.saturating_mul(16);
            let end_word = start_word
                .saturating_add(max_words)
                .min(self.pha_memory.len());
            let mut buf = Vec::with_capacity(end_word.saturating_sub(start_word).saturating_mul(4));
            if let Some(slice) = self
                .pha_memory
                .get(start_word.min(self.pha_memory.len())..end_word)
            {
                for &word in slice {
                    buf.extend_from_slice(&word.to_le_bytes());
                }
            }
            Ok(buf)
        } else {
            // List mode FIFO drain
            let take = max_words.min(self.list_fifo.len());
            let mut buf = Vec::with_capacity(take.saturating_mul(4));
            for _ in 0..take {
                if let Some(word) = self.list_fifo.pop_front() {
                    buf.extend_from_slice(&word.to_le_bytes());
                }
            }
            Ok(buf)
        }
    }

    fn handle_rh_hs_clear_data(&mut self, tx: &[u8]) -> Result<Vec<u8>> {
        if self.variant != DigiBaseUsbVariant::RadiationHardened {
            return Err(DigiBaseError::UnsupportedFeature {
                model: "digiBASE",
                feature: "RH High-Speed ClearData (0x04)",
            });
        }
        if tx.len() != 1 {
            return Err(DigiBaseError::Protocol(format!(
                "RH ClearData (0x04 HS) expected 1 byte, got {}",
                tx.len()
            )));
        }
        self.pha_memory.fill(0);
        self.list_fifo.clear();
        Ok(vec![0x01])
    }

    fn handle_rh_sys_opcode(&mut self, opcode: u8, pipe: UsbPipe, tx: &[u8]) -> Result<Vec<u8>> {
        match opcode {
            0x11 => {
                if self.variant != DigiBaseUsbVariant::RadiationHardened {
                    return Err(DigiBaseError::UnsupportedFeature {
                        model: "digiBASE",
                        feature: "HardwareResetFPGA (0x11)",
                    });
                }
                if pipe != UsbPipe::FullSpeed || tx != [0x11, 0x00, 0x02, 0x00] {
                    return Err(DigiBaseError::Protocol(format!(
                        "RH HardwareResetFPGA (0x11) invalid framing/payload: {tx:02X?}"
                    )));
                }
                self.fpga_hardware_reset_count = self.fpga_hardware_reset_count.saturating_add(1);
                Ok(vec![0x00, 0x00])
            }
            0x12 => {
                if self.variant != DigiBaseUsbVariant::RadiationHardened {
                    return Err(DigiBaseError::UnsupportedFeature {
                        model: "digiBASE",
                        feature: "QueryVersion (0x12)",
                    });
                }
                if pipe != UsbPipe::FullSpeed || tx != [0x12, 0x00, 0x06, 0x00] {
                    return Err(DigiBaseError::Protocol(format!(
                        "RH QueryVersion (0x12) invalid framing/payload: {tx:02X?}"
                    )));
                }
                let mut buf = Vec::with_capacity(6);
                buf.extend_from_slice(&[0x00, 0x00]);
                buf.extend_from_slice(&self.firmware_version.to_be_bytes());
                Ok(buf)
            }
            0x13 => {
                if self.variant != DigiBaseUsbVariant::RadiationHardened {
                    return Err(DigiBaseError::UnsupportedFeature {
                        model: "digiBASE",
                        feature: "GetFPGASEUStatus (0x13)",
                    });
                }
                if pipe != UsbPipe::FullSpeed || tx != [0x13, 0x00, 0x03, 0x00] {
                    return Err(DigiBaseError::Protocol(format!(
                        "RH GetFPGASEUStatus (0x13) invalid framing/payload: {tx:02X?}"
                    )));
                }
                Ok(vec![0x00, 0x00, self.seu_status])
            }
            _ => Err(DigiBaseError::Protocol(format!(
                "unsupported USB opcode 0x{opcode:02X}"
            ))),
        }
    }

    fn handle_set_hardware_state(&mut self, tx: &[u8]) -> Result<Vec<u8>> {
        let Some(state_payload) = tx.get(1..81).filter(|_| tx.len() == 81) else {
            return Err(DigiBaseError::Protocol(format!(
                "SetHardwareState (0x00) expected 81 bytes, got {}",
                tx.len()
            )));
        };

        // Preserve read-only hardware registers that the host cannot overwrite directly.
        let old_status = self.hardware_state[1];
        let old_hv_actual = self.hardware_state[3];
        let old_ff = self.hardware_state[8..12].to_vec();
        let old_fg_act = self.hardware_state[12..16].to_vec();
        let old_lt = self.hardware_state[28..32].to_vec();
        let old_rt = self.hardware_state[36..40].to_vec();
        let old_aux = self.hardware_state[44..56].to_vec();
        let old_off_act = self.hardware_state[62..64].to_vec();
        let old_ctrl2 = self.hardware_state[76];

        self.hardware_state.copy_from_slice(state_payload);

        self.hardware_state[1] = old_status;
        self.hardware_state[3] = old_hv_actual;
        self.hardware_state[8..12].copy_from_slice(&old_ff);
        self.hardware_state[12..16].copy_from_slice(&old_fg_act);
        self.hardware_state[28..32].copy_from_slice(&old_lt);
        self.hardware_state[36..40].copy_from_slice(&old_rt);
        self.hardware_state[44..56].copy_from_slice(&old_aux);
        self.hardware_state[62..64].copy_from_slice(&old_off_act);

        // Reflect Control bit 1 (Start) into Status bit 0 (Active).
        if (self.hardware_state[0] & 0x02) != 0 {
            self.hardware_state[1] |= 0x01;
        } else {
            self.hardware_state[1] &= !0x01;
        }

        // Clear transient strobe bits and latch loaded gain/offset values into actual registers.
        let fg_set = u32::from_le_bytes([
            self.hardware_state[16],
            self.hardware_state[17],
            self.hardware_state[18],
            self.hardware_state[19],
        ]);
        let fg_clean = fg_set & 0x007F_FFFF;
        self.hardware_state[16..20].copy_from_slice(&fg_clean.to_le_bytes());
        if (fg_set & 0x0080_0000) != 0 {
            self.hardware_state[12..16].copy_from_slice(&fg_clean.to_le_bytes());
        }

        let off_set = u16::from_le_bytes([self.hardware_state[64], self.hardware_state[65]]);
        let off_clean = off_set & 0x7FFF;
        self.hardware_state[64..66].copy_from_slice(&off_clean.to_le_bytes());
        if (off_set & 0x8000) != 0 {
            self.hardware_state[62..64].copy_from_slice(&off_clean.to_le_bytes());
        }

        let uld = u16::from_le_bytes([self.hardware_state[40], self.hardware_state[41]]);
        self.hardware_state[40..42].copy_from_slice(&(uld & 0x7FFF).to_le_bytes());

        // Control2 bit 0: clear live/real counters.
        let new_ctrl2 = self.hardware_state[76];
        if (new_ctrl2 & 0x01) != 0 {
            self.hardware_state[28..32].fill(0);
            self.hardware_state[36..40].fill(0);
        }

        // Control2 bit 2 rising edge: trigger 10-bit HVActual ADC sample.
        if (old_ctrl2 & 0x04) == 0 && (new_ctrl2 & 0x04) != 0 {
            let raw10 = self.hv_actual_override.unwrap_or_else(|| {
                if (self.hardware_state[0] & 0x40) != 0 {
                    u16::from_le_bytes([self.hardware_state[42], self.hardware_state[43]]) & 0x03FF
                } else {
                    0
                }
            });
            self.hardware_state[3] = u8::try_from(raw10 & 0xFF).unwrap_or(0);
            let high_bits = u8::try_from((raw10 >> 8_u16) & 0x03).unwrap_or(0);
            self.hardware_state[1] =
                (self.hardware_state[1] & !0x60) | ((high_bits & 0x03) << 5_u8);
        }

        Ok(vec![0x01])
    }

    /// Returns the current 80-byte USB hardware state buffer.
    #[must_use]
    pub const fn hardware_state(&self) -> &[u8; 80] {
        &self.hardware_state
    }

    /// Returns a mutable reference to the 80-byte USB hardware state buffer for test state injection.
    pub const fn hardware_state_mut(&mut self) -> &mut [u8; 80] {
        &mut self.hardware_state
    }

    /// Queues an error to be returned by the next [`UsbTransport::exchange`] invocation.
    pub fn inject_next_error(&mut self, err: DigiBaseError) {
        self.next_errors.push_back(err);
    }

    /// Returns whether the simulated FPGA SRAM is currently configured.
    #[must_use]
    pub const fn is_fpga_configured(&self) -> bool {
        self.fpga_configured
    }

    /// Returns whether `InitFPGA` (`0x04`) has armed the device for bitstream upload.
    #[must_use]
    pub const fn is_fpga_init_armed(&self) -> bool {
        self.fpga_init_armed
    }

    /// Returns the number of unread 32-bit words remaining in the List Mode FIFO.
    #[must_use]
    pub fn list_fifo_len(&self) -> usize {
        self.list_fifo.len()
    }

    /// Creates a new configured [`MockUsbTransport`] for `variant` initialized to
    /// `SetDefaultRegisterVals` defaults.
    #[must_use]
    pub fn new(variant: DigiBaseUsbVariant) -> Self {
        let serial = match variant {
            DigiBaseUsbVariant::Standard => "MOCK-DB-0001".to_owned(),
            DigiBaseUsbVariant::RadiationHardened => "MOCK-RH-0001".to_owned(),
        };
        Self {
            exchanges: Vec::new(),
            firmware_version: 2,
            fpga_bitstream_received: Vec::new(),
            fpga_configured: true,
            fpga_hardware_reset_count: 0,
            fpga_init_armed: false,
            hardware_state: default_usb_hardware_state_bytes(),
            hv_actual_override: None,
            insight_waveform: vec![0_u32; 256],
            list_fifo: VecDeque::new(),
            next_errors: VecDeque::new(),
            pha_memory: vec![0_u32; 1024],
            serial,
            seu_status: 0,
            variant,
        }
    }

    /// Creates a cold, unconfigured [`MockUsbTransport`] (`fpga_configured == false`).
    #[must_use]
    pub fn new_unconfigured(variant: DigiBaseUsbVariant) -> Self {
        let mut mock = Self::new(variant);
        mock.fpga_configured = false;
        mock
    }

    /// Returns the simulated 1024-channel PHA memory slice.
    #[must_use]
    pub fn pha_memory(&self) -> &[u32] {
        &self.pha_memory
    }

    /// Appends raw 32-bit List Mode words to the simulated FIFO.
    pub fn push_list_words(&mut self, words: &[u32]) {
        self.list_fifo.extend(words.iter().copied());
    }

    fn require_mca_pipe(&self, op_name: &str, pipe: UsbPipe) -> Result<()> {
        if pipe != self.variant.mca_pipe() {
            return Err(DigiBaseError::Protocol(format!(
                "{op_name} on {:?} requires {:?} pipe, got {pipe:?}",
                self.variant,
                self.variant.mca_pipe()
            )));
        }
        Ok(())
    }

    /// Sets the RH firmware version number returned by opcode `0x12`.
    pub const fn set_firmware_version(&mut self, version: u32) {
        self.firmware_version = version;
    }

    /// Sets whether the simulated FPGA SRAM is currently configured.
    pub const fn set_fpga_configured(&mut self, configured: bool) {
        self.fpga_configured = configured;
    }

    /// Overrides the 10-bit `HVActual` value latched when `Control2` bit 2 triggers an ADC read.
    ///
    /// Pass `None` to track `HVSetting` automatically whenever HV is enabled (`Control & 0x40`).
    pub fn set_hv_actual_raw(&mut self, raw10: Option<u16>) {
        self.hv_actual_override = raw10.map(|val| val & 0x03FF);
    }

    /// Explicitly sets or clears `Status` bit 2 (`0x04`, `eStatusWfmReady`).
    pub const fn set_insight_ready(&mut self, ready: bool) {
        if ready {
            self.hardware_state[1] |= 0x04;
        } else {
            self.hardware_state[1] &= !0x04;
        }
    }

    /// Loads up to 256 raw 32-bit `InSight` waveform words and sets `Status` bit 2 (`0x04` ready).
    pub fn set_insight_samples(&mut self, samples: &[u32]) {
        self.insight_waveform.fill(0);
        let count = samples.len().min(self.insight_waveform.len());
        if let (Some(dst), Some(src)) =
            (self.insight_waveform.get_mut(..count), samples.get(..count))
        {
            dst.copy_from_slice(src);
        }
        self.hardware_state[1] |= 0x04;
    }

    /// Sets the PHA count stored at `channel` (silently ignored if `channel >= 1024`).
    pub fn set_pha_channel(&mut self, channel: usize, count: u32) {
        if let Some(slot) = self.pha_memory.get_mut(channel) {
            *slot = count;
        }
    }

    /// Sets the RH FPGA SEU status byte returned by opcode `0x13`.
    pub const fn set_seu_status(&mut self, seu: u8) {
        self.seu_status = seu;
    }

    /// Overrides the reported USB serial number string.
    #[must_use]
    pub fn with_serial<Serial: Into<String>>(mut self, serial: Serial) -> Self {
        self.serial = serial.into();
        self
    }
}

impl UsbTransport for MockUsbTransport {
    fn exchange<'fut>(
        &'fut mut self,
        pipe: UsbPipe,
        framing: UsbFraming,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            if let Some(err) = self.next_errors.pop_front() {
                return Err(err);
            }
            let rx = self.handle_exchange(pipe, framing, tx, max_rx_len)?;
            self.exchanges.push(RecordedUsbExchange {
                framing,
                pipe,
                rx: rx.clone(),
                tx: tx.to_vec(),
            });
            Ok(rx)
        })
    }

    fn serial_number(&self) -> Option<&str> {
        Some(self.serial.as_str())
    }

    fn variant(&self) -> DigiBaseUsbVariant {
        self.variant
    }
}

/// Builds the 80-byte USB hardware state block initialized to factory register defaults.
#[must_use]
pub fn default_usb_hardware_state_bytes() -> [u8; 80] {
    let mut state = [0_u8; 80];
    state[0] = 0x01; // Control: PHA mode, stopped, HV off
    state[2] = 0x18; // Width: 24 (2.0 us)
    state[5] = 0x10; // InSightCtl: eInsightCtlWfmSource = 1
    state[7] = 0x03; // AuxCtl: 2ENABLE
    state[12..16].copy_from_slice(&0x0020_0000_u32.to_le_bytes()); // FineGainAct = 0.5
    state[16..20].copy_from_slice(&0x0020_0000_u32.to_le_bytes()); // FineGainSet = 0.5
    state[20..24].copy_from_slice(&0x0000_2800_u32.to_le_bytes()); // LLD = ch 10 @ gain 0.5
    state[40..42].copy_from_slice(&0x03FF_u16.to_le_bytes()); // ULD = 1023
    state[72..74].copy_from_slice(&0x0040_u16.to_le_bytes()); // MemSize = 64 blocks (4096 B)
    state[77] = 0x0C; // PurInspTim = 12
    state[78] = 0x24; // PurProtTim = 36
    state
}
