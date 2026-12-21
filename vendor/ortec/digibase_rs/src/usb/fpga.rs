//! Volatile SRAM FPGA bitstream loading, reset, version query, and SEU telemetry for
//! USB `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`).
//!
//! All FPGA management opcodes (`0x04`, `0x05`, `0x06`, `0x11`, `0x12`, `0x13`) execute on
//! [`UsbPipe::FullSpeed`] on **both** Standard and Radiation-Hardened hardware.

use std::path::{Path, PathBuf};

use tracing::{debug, trace};

use crate::error::{DigiBaseError, Result};
use crate::transport::{DigiBaseUsbVariant, UsbFraming, UsbPipe, UsbTransport};
use crate::usb::state::{CTRL_RESET_SHAPING, HardwareState, write_hardware_state};

/// Maximum FPGA `.rbf` payload bytes per `LoadFPGA` (`0x05`) chunk (`0xEFF0` = `61,424` bytes).
pub const FPGA_CHUNK_MAX: usize = 0xEFF0;

/// USB Full-Speed opcode for `InitFPGA` (`0x04`).
pub const OPCODE_INIT_FPGA: u8 = 0x04;

/// USB Full-Speed opcode for `LoadFPGA` (`0x05`).
pub const OPCODE_LOAD_FPGA: u8 = 0x05;

/// USB Full-Speed opcode for `IsFPGAConfigured` (`0x06`).
pub const OPCODE_IS_FPGA_CONFIGURED: u8 = 0x06;

/// USB Full-Speed opcode for RH `HardwareResetFPGA` (`0x11`).
pub const OPCODE_HARDWARE_RESET_FPGA: u8 = 0x11;

/// USB Full-Speed opcode for RH firmware version query (`0x12`).
pub const OPCODE_QUERY_RH_VERSION: u8 = 0x12;

/// USB Full-Speed opcode for RH `GetFPGASEUStatus` (`0x13`).
pub const OPCODE_GET_FPGA_SEU_STATUS: u8 = 0x13;

/// Validated non-empty Altera passive-serial `.rbf` FPGA bitstream (`digiBase.rbf` or
/// `digiBaseRH.rbf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpgaBitstream {
    bytes: Vec<u8>,
}

impl FpgaBitstream {
    /// Returns the raw `.rbf` byte slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Wraps raw `.rbf` bytes, rejecting an empty bitstream.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `bytes` is empty.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        if bytes.is_empty() {
            return Err(DigiBaseError::invalid_parameter(
                "bitstream",
                "FPGA .rbf bitstream must not be empty",
            ));
        }
        Ok(Self { bytes })
    }

    /// Reads an Altera `.rbf` bitstream from disk.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Io`] if reading the file fails, or [`DigiBaseError::InvalidParameter`] if the
    /// file is empty.
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(bytes)
    }

    /// Returns `true` if the bitstream has length 0 (always `false` for constructed instances).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Returns the bitstream length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
}

/// Source from which an FPGA `.rbf` bitstream can be resolved for a connected USB variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FpgaSource {
    /// Explicit pre-loaded bitstream used directly.
    Bitstream(FpgaBitstream),
    /// Directory containing `digiBase.rbf` (Standard) and/or `digiBaseRH.rbf` (RH).
    Directory(PathBuf),
}

impl FpgaSource {
    /// Resolves the appropriate [`FpgaBitstream`] for `variant`.
    ///
    /// For [`Self::Directory`], loads `digiBase.rbf` for [`DigiBaseUsbVariant::Standard`] or
    /// `digiBaseRH.rbf` for [`DigiBaseUsbVariant::RadiationHardened`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Io`] if the resolved `.rbf` file cannot be read, or
    /// [`DigiBaseError::InvalidParameter`] if the file is empty.
    pub fn resolve_for_variant(&self, variant: DigiBaseUsbVariant) -> Result<FpgaBitstream> {
        match self {
            Self::Bitstream(bs) => Ok(bs.clone()),
            Self::Directory(dir) => FpgaBitstream::from_file(dir.join(variant.rbf_filename())),
        }
    }
}

/// Single-Event Upset (SEU) logic status reported by `digiBASE-RH` opcode `0x13`
/// (`GetFPGASEUStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SeuStatus {
    /// Raw SEU status byte (`0` = nominal / no upset detected; non-zero = upset fault).
    pub raw: u8,
}

impl SeuStatus {
    /// Returns `true` if a non-zero SEU / logic fault is indicated.
    #[must_use]
    pub const fn has_upset(&self) -> bool {
        self.raw != 0
    }

    /// Constructs an [`SeuStatus`] from its raw wire byte.
    #[must_use]
    pub const fn new(raw: u8) -> Self {
        Self { raw }
    }
}

/// Queries whether the USB device's volatile SRAM FPGA is currently configured (`0x06`,
/// `IsFPGAConfigured`).
///
/// Note the opposite reply polarity between hardware variants:
/// - **Standard (`PID 0x000F`)**: FS `SendCommandZlp`, TX `[0x06]`, configured iff `rx[0] == 1`.
/// - **`digiBASE-RH` (`PID 0x001F`)**: FS `UsbDialogPadByte`, TX `[0x06, 0x00, 0x02, 0x00]`,
///   configured iff `rx[0] == 0`.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::Protocol`] if the device returns an empty reply.
pub async fn is_fpga_configured<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<bool> {
    let variant = transport.variant();
    trace!(?variant, "USB IsFPGAConfigured (0x06)");
    match variant {
        DigiBaseUsbVariant::Standard => {
            let rx = transport
                .exchange(
                    UsbPipe::FullSpeed,
                    UsbFraming::SendCommandZlp,
                    &[OPCODE_IS_FPGA_CONFIGURED],
                    2,
                )
                .await?;
            let status = rx.first().copied().ok_or_else(|| {
                DigiBaseError::Protocol(
                    "Standard IsFPGAConfigured (0x06) returned empty reply".to_owned(),
                )
            })?;
            Ok(status == 1)
        }
        DigiBaseUsbVariant::RadiationHardened => {
            let rx = transport
                .exchange(
                    UsbPipe::FullSpeed,
                    UsbFraming::UsbDialogPadByte,
                    &[OPCODE_IS_FPGA_CONFIGURED, 0x00, 0x02, 0x00],
                    2,
                )
                .await?;
            let err_mac = rx.first().copied().ok_or_else(|| {
                DigiBaseError::Protocol(
                    "RH IsFPGAConfigured (0x06) returned empty reply".to_owned(),
                )
            })?;
            Ok(err_mac == 0)
        }
    }
}

/// Prepares the Altera SRAM FPGA for passive-serial configuration (`0x04`, `InitFPGA`).
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::FpgaLoadFailed`] if RH reports a non-zero `err_mac`.
pub async fn init_fpga<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<()> {
    let variant = transport.variant();
    debug!(?variant, "USB InitFPGA (0x04)");
    match variant {
        DigiBaseUsbVariant::Standard => {
            let rx = transport
                .exchange(
                    UsbPipe::FullSpeed,
                    UsbFraming::SendCommandZlp,
                    &[OPCODE_INIT_FPGA],
                    2,
                )
                .await?;
            if rx.is_empty() {
                return Err(DigiBaseError::FpgaLoadFailed(
                    "Standard InitFPGA (0x04) returned empty reply".to_owned(),
                ));
            }
        }
        DigiBaseUsbVariant::RadiationHardened => {
            let rx = transport
                .exchange(
                    UsbPipe::FullSpeed,
                    UsbFraming::UsbDialogPadByte,
                    &[OPCODE_INIT_FPGA, 0x00, 0x02, 0x00],
                    2,
                )
                .await?;
            let err_mac = rx.first().copied().ok_or_else(|| {
                DigiBaseError::FpgaLoadFailed("RH InitFPGA (0x04) returned empty reply".to_owned())
            })?;
            if err_mac != 0 {
                let err_mic = rx.get(1).copied().unwrap_or(0);
                return Err(DigiBaseError::FpgaLoadFailed(format!(
                    "RH InitFPGA (0x04) rejected (err_mac={err_mac}, err_mic={err_mic})"
                )));
            }
        }
    }
    Ok(())
}

/// Executes the complete FPGA cold-boot upload sequence:
/// 1. `init_fpga` (`0x04`)
/// 2. Streams `bitstream` in chunks up to [`FPGA_CHUNK_MAX`] (`0xEFF0` = 61,424 B) via `0x05` on
///    [`UsbPipe::FullSpeed`] with [`UsbFraming::SendCommandZlp`]
/// 3. Verifies configuration via `is_fpga_configured` (`0x06`)
/// 4. On `digiBASE-RH`, issues `hardware_reset_fpga` (`0x11`)
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::FpgaLoadFailed`] if any step fails or post-load
/// verification reports the FPGA is still unconfigured.
pub async fn load_fpga_bitstream<T: UsbTransport + ?Sized>(
    transport: &mut T,
    bitstream: &FpgaBitstream,
) -> Result<()> {
    let variant = transport.variant();
    debug!(
        ?variant,
        total_bytes = bitstream.len(),
        "Starting USB FPGA bitstream upload"
    );

    init_fpga(transport).await?;

    let mut tx_buf = Vec::new();
    for (chunk_idx, chunk) in bitstream.as_bytes().chunks(FPGA_CHUNK_MAX).enumerate() {
        send_load_fpga_chunk(transport, variant, chunk_idx, chunk, &mut tx_buf).await?;
    }

    if !is_fpga_configured(transport).await? {
        return Err(DigiBaseError::FpgaLoadFailed(
            "FPGA did not report configured after bitstream upload".to_owned(),
        ));
    }

    if variant == DigiBaseUsbVariant::RadiationHardened {
        hardware_reset_fpga(transport).await?;
    }

    Ok(())
}

async fn send_load_fpga_chunk<T: UsbTransport + ?Sized>(
    transport: &mut T,
    variant: DigiBaseUsbVariant,
    chunk_idx: usize,
    chunk: &[u8],
    tx_buf: &mut Vec<u8>,
) -> Result<()> {
    tx_buf.clear();
    let max_rx = match variant {
        DigiBaseUsbVariant::Standard => {
            tx_buf.reserve(chunk.len().saturating_add(1));
            tx_buf.push(OPCODE_LOAD_FPGA);
            tx_buf.extend_from_slice(chunk);
            1
        }
        DigiBaseUsbVariant::RadiationHardened => {
            tx_buf.reserve(chunk.len().saturating_add(4));
            tx_buf.extend_from_slice(&[OPCODE_LOAD_FPGA, 0x00, 0x02, 0x00]);
            tx_buf.extend_from_slice(chunk);
            2
        }
    };

    trace!(
        ?variant,
        chunk_idx,
        chunk_bytes = chunk.len(),
        tx_bytes = tx_buf.len(),
        "Sending LoadFPGA (0x05) chunk on FullSpeed pipe"
    );

    let rx = transport
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            tx_buf,
            max_rx,
        )
        .await?;

    validate_load_fpga_reply(variant, chunk_idx, &rx)
}

fn validate_load_fpga_reply(
    variant: DigiBaseUsbVariant,
    chunk_idx: usize,
    rx: &[u8],
) -> Result<()> {
    match variant {
        DigiBaseUsbVariant::Standard => {
            if rx.is_empty() {
                return Err(DigiBaseError::FpgaLoadFailed(format!(
                    "Standard LoadFPGA chunk {chunk_idx} returned empty reply"
                )));
            }
        }
        DigiBaseUsbVariant::RadiationHardened => {
            let err_mac = rx.first().copied().ok_or_else(|| {
                DigiBaseError::FpgaLoadFailed(format!(
                    "RH LoadFPGA chunk {chunk_idx} returned empty reply"
                ))
            })?;
            if err_mac != 0 {
                let err_mic = rx.get(1).copied().unwrap_or(0);
                return Err(DigiBaseError::FpgaLoadFailed(format!(
                    "RH LoadFPGA chunk {chunk_idx} failed (err_mac={err_mac}, err_mic={err_mic})"
                )));
            }
        }
    }
    Ok(())
}

/// Issues `HardwareResetFPGA` (`0x11`) on `digiBASE-RH`; no-op on Standard.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::FpgaLoadFailed`] if RH reports a non-zero `err_mac`.
pub async fn hardware_reset_fpga<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<()> {
    if transport.variant() != DigiBaseUsbVariant::RadiationHardened {
        return Ok(());
    }
    debug!("USB RH HardwareResetFPGA (0x11)");
    let rx = transport
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[OPCODE_HARDWARE_RESET_FPGA, 0x00, 0x02, 0x00],
            2,
        )
        .await?;
    let err_mac = rx.first().copied().ok_or_else(|| {
        DigiBaseError::FpgaLoadFailed("RH HardwareResetFPGA (0x11) returned empty reply".to_owned())
    })?;
    if err_mac != 0 {
        let err_mic = rx.get(1).copied().unwrap_or(0);
        return Err(DigiBaseError::FpgaLoadFailed(format!(
            "RH HardwareResetFPGA (0x11) failed (err_mac={err_mac}, err_mic={err_mic})"
        )));
    }
    Ok(())
}

/// Pulses `Control` bit 7 (`CTRL_RESET_SHAPING` = `0x80`) high then low via two `SetHardwareState`
/// writes (`ResetFPGA`).
///
/// # Errors
/// Returns transport or protocol errors from `SetHardwareState`.
pub async fn reset_fpga<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
) -> Result<()> {
    debug!("USB ResetFPGA (Control bit 7 pulse)");
    state.control |= CTRL_RESET_SHAPING;
    write_hardware_state(transport, state).await?;
    state.control &= !CTRL_RESET_SHAPING;
    write_hardware_state(transport, state).await?;
    Ok(())
}

/// Reads the FPGA Single-Event Upset (SEU) status (`0x13`, `GetFPGASEUStatus`).
///
/// On Standard `digiBASE`, returns [`SeuStatus`] `{ raw: 0 }` without performing USB I/O.
/// On `digiBASE-RH`, sends `[0x13, 0x00, 0x03, 0x00]` on `FullSpeed` (`SendCommandZlp`) and
/// returns `rx[2]`.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::Protocol`] if RH returns fewer than 3 bytes.
pub async fn read_fpga_seu_status<T: UsbTransport + ?Sized>(
    transport: &mut T,
) -> Result<SeuStatus> {
    if transport.variant() != DigiBaseUsbVariant::RadiationHardened {
        return Ok(SeuStatus::new(0));
    }
    trace!("USB RH GetFPGASEUStatus (0x13)");
    let rx = transport
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::SendCommandZlp,
            &[OPCODE_GET_FPGA_SEU_STATUS, 0x00, 0x03, 0x00],
            3,
        )
        .await?;
    let [_, _, seu_byte, ..] = rx.as_slice() else {
        return Err(DigiBaseError::Protocol(format!(
            "RH GetFPGASEUStatus (0x13) returned {} bytes, expected 3",
            rx.len()
        )));
    };
    Ok(SeuStatus::new(*seu_byte))
}

/// Queries the `digiBASE-RH` firmware version number via full-speed dialog opcode `0x12`.
///
/// Returns `Ok(None)` without USB I/O on Standard `digiBASE`. On `digiBASE-RH`, sends
/// `[0x12, 0x00, 0x06, 0x00]` on `FullSpeed` (`UsbDialogPadByte`) and decodes
/// `u32::from_be_bytes(rx[2..6])`.
///
/// # Errors
/// Returns transport errors, [`DigiBaseError::Protocol`] if fewer than 6 bytes are returned, or
/// [`DigiBaseError::CommandRejected`] if `rx[0] != 0`.
pub async fn query_rh_version<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<Option<u32>> {
    if transport.variant() != DigiBaseUsbVariant::RadiationHardened {
        return Ok(None);
    }
    trace!("USB RH QueryVersion (0x12)");
    let rx = transport
        .exchange(
            UsbPipe::FullSpeed,
            UsbFraming::UsbDialogPadByte,
            &[OPCODE_QUERY_RH_VERSION, 0x00, 0x06, 0x00],
            6,
        )
        .await?;
    let &[err_mac, err_mic, b0, b1, b2, b3, ..] = rx.as_slice() else {
        return Err(DigiBaseError::Protocol(format!(
            "RH QueryVersion (0x12) returned {} bytes, expected 6",
            rx.len()
        )));
    };
    if err_mac != 0 {
        return Err(DigiBaseError::CommandRejected {
            macro_code: err_mac,
            micro_code: err_mic,
        });
    }
    let version = u32::from_be_bytes([b0, b1, b2, b3]);
    Ok(Some(version))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::transport::{BoxFuture, MockUsbTransport};

    struct ScriptedUsbTransport {
        replies: VecDeque<Vec<u8>>,
        variant: DigiBaseUsbVariant,
    }

    impl ScriptedUsbTransport {
        fn new(variant: DigiBaseUsbVariant, replies: impl IntoIterator<Item = Vec<u8>>) -> Self {
            Self {
                replies: replies.into_iter().collect(),
                variant,
            }
        }
    }

    impl UsbTransport for ScriptedUsbTransport {
        fn exchange<'fut>(
            &'fut mut self,
            _pipe: UsbPipe,
            _framing: UsbFraming,
            _tx: &'fut [u8],
            _max_rx_len: usize,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            let reply = self.replies.pop_front().unwrap_or_default();
            Box::pin(async move { Ok(reply) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("SCRIPTED")
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    #[test]
    fn bitstream_rejects_empty_and_resolves_from_directory() {
        assert!(matches!(
            FpgaBitstream::from_bytes(Vec::new()),
            Err(DigiBaseError::InvalidParameter {
                name: "bitstream",
                ..
            })
        ));

        let bs = FpgaBitstream::from_bytes(vec![0xFF, 0xAA, 0x55]).unwrap();
        assert_eq!(bs.len(), 3);
        assert!(!bs.is_empty());
        assert_eq!(bs.as_bytes(), &[0xFF, 0xAA, 0x55]);

        let src = FpgaSource::Bitstream(bs.clone());
        assert_eq!(
            src.resolve_for_variant(DigiBaseUsbVariant::Standard)
                .unwrap(),
            bs
        );
        assert_eq!(
            src.resolve_for_variant(DigiBaseUsbVariant::RadiationHardened)
                .unwrap(),
            bs
        );

        // Directory resolution with temp directory
        let tmp_dir = std::env::temp_dir().join(format!(
            "digibase_fpga_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        std::fs::write(tmp_dir.join("digiBase.rbf"), b"STD_RBF_DATA").unwrap();
        std::fs::write(tmp_dir.join("digiBaseRH.rbf"), b"RH_RBF_DATA").unwrap();

        let dir_src = FpgaSource::Directory(tmp_dir.clone());
        assert_eq!(
            dir_src
                .resolve_for_variant(DigiBaseUsbVariant::Standard)
                .unwrap()
                .as_bytes(),
            b"STD_RBF_DATA"
        );
        assert_eq!(
            dir_src
                .resolve_for_variant(DigiBaseUsbVariant::RadiationHardened)
                .unwrap()
                .as_bytes(),
            b"RH_RBF_DATA"
        );

        std::fs::remove_dir_all(&tmp_dir).unwrap();
    }

    #[tokio::test]
    async fn standard_multi_chunk_164kb_fpga_upload_and_opposite_polarity() {
        // Real digiBase.rbf is 166,965 bytes -> 3 chunks: 0xEFF0, 0xEFF0, 44,117
        let payload: Vec<u8> = (0..166_965_usize)
            .map(|idx| u8::try_from(idx.wrapping_mul(31) & 0xFF).unwrap())
            .collect();
        let bs = FpgaBitstream::from_bytes(payload.clone()).unwrap();

        let mut mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
        assert!(!is_fpga_configured(&mut mock).await.unwrap());
        assert_eq!(mock.exchanges().first().unwrap().tx, vec![0x06]);
        assert_eq!(mock.exchanges().first().unwrap().rx, vec![0x00, 0x00]); // Standard: 0 = unconfigured

        mock.clear_exchanges();
        load_fpga_bitstream(&mut mock, &bs).await.unwrap();

        // Sequence: InitFPGA (0x04) + 3x LoadFPGA (0x05) + IsFPGAConfigured (0x06) = 5 exchanges
        let ex = mock.exchanges();
        assert_eq!(ex.len(), 5);
        let init_ex = ex.first().expect("init_ex");
        let chunk0 = ex.get(1).expect("chunk0");
        let chunk1 = ex.get(2).expect("chunk1");
        let chunk2 = ex.get(3).expect("chunk2");
        let cfg_ex = ex.get(4).expect("cfg_ex");
        assert_eq!(init_ex.pipe, UsbPipe::FullSpeed);
        assert_eq!(init_ex.framing, UsbFraming::SendCommandZlp);
        assert_eq!(init_ex.tx, vec![0x04]);

        // Chunk 0: [0x05] + 0xEFF0 bytes
        assert_eq!(chunk0.pipe, UsbPipe::FullSpeed);
        assert_eq!(chunk0.framing, UsbFraming::SendCommandZlp);
        assert_eq!(chunk0.tx.len(), 1 + FPGA_CHUNK_MAX);
        assert_eq!(chunk0.tx.first().copied(), Some(0x05));

        // Chunk 1: [0x05] + 0xEFF0 bytes
        assert_eq!(chunk1.tx.len(), 1 + FPGA_CHUNK_MAX);
        assert_eq!(chunk1.tx.first().copied(), Some(0x05));

        // Chunk 2: [0x05] + 44,117 bytes
        assert_eq!(chunk2.tx.len(), 1 + (166_965 - 2 * FPGA_CHUNK_MAX));
        assert_eq!(chunk2.tx.first().copied(), Some(0x05));

        // Verify configured: Standard rx[0] == 1
        assert_eq!(cfg_ex.tx, vec![0x06]);
        assert_eq!(cfg_ex.rx, vec![0x01, 0x00]);

        assert!(mock.is_fpga_configured());
        assert_eq!(mock.fpga_bitstream_received(), payload.as_slice());
        assert_eq!(mock.fpga_hardware_reset_count(), 0);
    }

    #[tokio::test]
    async fn rh_multi_chunk_73kb_fpga_upload_opposite_polarity_and_hw_reset() {
        // Real digiBaseRH.rbf is 74,474 bytes -> 2 chunks: 0xEFF0, 13,050
        let payload: Vec<u8> = (0..74_474_usize)
            .map(|idx| u8::try_from(idx.wrapping_mul(17) & 0xFF).unwrap())
            .collect();
        let bs = FpgaBitstream::from_bytes(payload.clone()).unwrap();

        let mut mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::RadiationHardened);
        assert!(!is_fpga_configured(&mut mock).await.unwrap());
        assert_eq!(mock.exchanges().len(), 1);
        let probe_ex = mock.exchanges().first().expect("probe_ex");
        assert_eq!(probe_ex.pipe, UsbPipe::FullSpeed);
        assert_eq!(probe_ex.framing, UsbFraming::UsbDialogPadByte);
        assert_eq!(probe_ex.tx, vec![0x06, 0x00, 0x02, 0x00]);
        assert_eq!(probe_ex.rx, vec![0x01, 0x00]); // RH opposite polarity: 1 = unconfigured

        mock.clear_exchanges();
        load_fpga_bitstream(&mut mock, &bs).await.unwrap();

        // Sequence: InitFPGA (0x04) + 2x LoadFPGA (0x05) + IsFPGAConfigured (0x06) + HardwareResetFPGA (0x11) = 5
        let ex = mock.exchanges();
        assert_eq!(ex.len(), 5);
        let init_ex = ex.first().expect("init_ex");
        let chunk0 = ex.get(1).expect("chunk0");
        let chunk1 = ex.get(2).expect("chunk1");
        let cfg_ex = ex.get(3).expect("cfg_ex");
        let reset_ex = ex.get(4).expect("reset_ex");
        assert_eq!(init_ex.pipe, UsbPipe::FullSpeed);
        assert_eq!(init_ex.framing, UsbFraming::UsbDialogPadByte);
        assert_eq!(init_ex.tx, vec![0x04, 0x00, 0x02, 0x00]);

        // Both LoadFPGA chunks use FullSpeed + SendCommandZlp + [0x05, 0x00, 0x02, 0x00] prefix!
        assert_eq!(chunk0.pipe, UsbPipe::FullSpeed);
        assert_eq!(chunk0.framing, UsbFraming::SendCommandZlp);
        assert_eq!(chunk0.tx.len(), 4 + FPGA_CHUNK_MAX);
        assert_eq!(
            chunk0.tx.get(0..4),
            Some([0x05, 0x00, 0x02, 0x00].as_slice())
        );

        assert_eq!(chunk1.pipe, UsbPipe::FullSpeed);
        assert_eq!(chunk1.framing, UsbFraming::SendCommandZlp);
        assert_eq!(chunk1.tx.len(), 4 + (74_474 - FPGA_CHUNK_MAX));
        assert_eq!(
            chunk1.tx.get(0..4),
            Some([0x05, 0x00, 0x02, 0x00].as_slice())
        );

        // Verify configured: RH rx[0] == 0
        assert_eq!(cfg_ex.tx, vec![0x06, 0x00, 0x02, 0x00]);
        assert_eq!(cfg_ex.rx, vec![0x00, 0x00]);

        // HardwareResetFPGA (0x11)
        assert_eq!(reset_ex.pipe, UsbPipe::FullSpeed);
        assert_eq!(reset_ex.framing, UsbFraming::UsbDialogPadByte);
        assert_eq!(reset_ex.tx, vec![0x11, 0x00, 0x02, 0x00]);

        assert!(mock.is_fpga_configured());
        assert_eq!(mock.fpga_bitstream_received(), payload.as_slice());
        assert_eq!(mock.fpga_hardware_reset_count(), 1);
    }

    #[tokio::test]
    async fn fpga_upload_on_exact_64_byte_tx_boundary_uses_zlp_framing() {
        // Standard: 63-byte chunk + 1-byte opcode = 64 bytes -> tx.len() % 64 == 0
        let bs_std = FpgaBitstream::from_bytes(vec![0xAB; 63]).unwrap();
        let mut std_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
        load_fpga_bitstream(&mut std_mock, &bs_std).await.unwrap();
        assert_eq!(std_mock.exchanges().get(1).unwrap().tx.len(), 64);
        assert_eq!(
            std_mock.exchanges().get(1).unwrap().framing,
            UsbFraming::SendCommandZlp
        );

        // RH: 60-byte chunk + 4-byte header = 64 bytes -> tx.len() % 64 == 0
        let bs_rh = FpgaBitstream::from_bytes(vec![0xCD; 60]).unwrap();
        let mut rh_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::RadiationHardened);
        load_fpga_bitstream(&mut rh_mock, &bs_rh).await.unwrap();
        assert_eq!(rh_mock.exchanges().get(1).unwrap().tx.len(), 64);
        assert_eq!(
            rh_mock.exchanges().get(1).unwrap().framing,
            UsbFraming::SendCommandZlp
        );
    }

    #[tokio::test]
    async fn reset_fpga_seu_status_and_rh_version_match_protocol() {
        // Standard: SEU returns 0 without I/O, version returns None without I/O, hw reset is no-op
        let mut std_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        assert_eq!(
            read_fpga_seu_status(&mut std_mock).await.unwrap(),
            SeuStatus::new(0)
        );
        assert!(!SeuStatus::new(0).has_upset());
        assert_eq!(query_rh_version(&mut std_mock).await.unwrap(), None);
        hardware_reset_fpga(&mut std_mock).await.unwrap();
        assert_eq!(std_mock.exchanges().len(), 0);

        // ResetFPGA pulses Control bit 7 high then low via two SetHardwareState writes
        let mut state = HardwareState::default_safe();
        reset_fpga(&mut std_mock, &mut state).await.unwrap();
        assert_eq!(std_mock.exchanges().len(), 2);
        assert_eq!(
            std_mock
                .exchanges()
                .first()
                .unwrap()
                .tx
                .get(1)
                .copied()
                .unwrap()
                & CTRL_RESET_SHAPING,
            CTRL_RESET_SHAPING
        );
        assert_eq!(
            std_mock
                .exchanges()
                .get(1)
                .unwrap()
                .tx
                .get(1)
                .copied()
                .unwrap()
                & CTRL_RESET_SHAPING,
            0
        );
        assert_eq!(state.control & CTRL_RESET_SHAPING, 0);

        // RH: SEU (0x13) and Version (0x12)
        let mut rh_mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        rh_mock.set_seu_status(0x05);
        rh_mock.set_firmware_version(0x0000_0042);

        let seu = read_fpga_seu_status(&mut rh_mock).await.unwrap();
        assert_eq!(seu, SeuStatus::new(0x05));
        assert!(seu.has_upset());
        assert_eq!(
            rh_mock.exchanges().first().unwrap().pipe,
            UsbPipe::FullSpeed
        );
        assert_eq!(
            rh_mock.exchanges().first().unwrap().framing,
            UsbFraming::SendCommandZlp
        );
        assert_eq!(
            rh_mock.exchanges().first().unwrap().tx,
            vec![0x13, 0x00, 0x03, 0x00]
        );

        let ver = query_rh_version(&mut rh_mock).await.unwrap();
        assert_eq!(ver, Some(0x0000_0042));
        assert_eq!(rh_mock.exchanges().get(1).unwrap().pipe, UsbPipe::FullSpeed);
        assert_eq!(
            rh_mock.exchanges().get(1).unwrap().framing,
            UsbFraming::UsbDialogPadByte
        );
        assert_eq!(
            rh_mock.exchanges().get(1).unwrap().tx,
            vec![0x12, 0x00, 0x06, 0x00]
        );
    }

    #[tokio::test]
    async fn fpga_error_paths_post_load_unconfigured_version_rejected_and_seu_short_read() {
        let bs = FpgaBitstream::from_bytes(vec![0xAA; 16]).unwrap();

        // Post-load IsFPGAConfigured returns unconfigured (Standard rx[0] == 0) -> FpgaLoadFailed
        let mut std_unconf = ScriptedUsbTransport::new(
            DigiBaseUsbVariant::Standard,
            [
                vec![0x01, 0x00], // InitFPGA (0x04)
                vec![0x01],       // LoadFPGA (0x05)
                vec![0x00, 0x00], // IsFPGAConfigured (0x06) -> not configured!
            ],
        );
        assert!(matches!(
            load_fpga_bitstream(&mut std_unconf, &bs).await,
            Err(DigiBaseError::FpgaLoadFailed(_))
        ));

        // query_rh_version non-zero err_mac -> CommandRejected
        let mut rh_ver_err = ScriptedUsbTransport::new(
            DigiBaseUsbVariant::RadiationHardened,
            [vec![0x83, 0x85, 0x00, 0x00, 0x00, 0x00]],
        );
        assert!(matches!(
            query_rh_version(&mut rh_ver_err).await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0x83,
                micro_code: 0x85
            })
        ));

        // read_fpga_seu_status short read (< 3 bytes) -> Protocol
        let mut rh_seu_short =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::RadiationHardened, [vec![0x00, 0x00]]);
        assert!(matches!(
            read_fpga_seu_status(&mut rh_seu_short).await,
            Err(DigiBaseError::Protocol(_))
        ));
    }
}
