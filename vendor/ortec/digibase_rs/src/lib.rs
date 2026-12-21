#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Async Rust driver and wire-protocol library for ORTEC `digiBASE`, `digiBASE-RH`,
//! and `digiBASE-E` multichannel analyzers (MCAs).
//!
//! # Supported Hardware
//! - **USB `digiBASE`** (`VID 0x0A2D`, `PID 0x000F`): Full-Speed bulk USB binary state-block
//!   protocol with volatile SRAM FPGA bitstream loading (`digiBase.rbf`).
//! - **USB `digiBASE-RH`** (`VID 0x0A2D`, `PID 0x001F`): Radiation-hardened dual-pipe bulk USB
//!   protocol (`digiBaseRH.rbf`), hardware FPGA reset, and SEU status telemetry.
//! - **Ethernet `digiBASE-E`**: UDP broadcast discovery (port `25122`) and TCP binary `MMCmd`
//!   framed register/data protocol (port `41598`).
//!
//! # Cargo Features
//! - `usb` *(default)*: Enables native USB bulk transport via `nusb` (with Tokio integration).
//! - `ethernet` *(default)*: Enables TCP/UDP Ethernet transport via `tokio::net`.
//! - `ascii`: Enables the opt-in CONNECTIONS-32 ASCII command adapter (`send_ascii`,
//!   `AsciiResponse`, `ortec_checksum`, `format_status`).
//! - `serde`: Enables `serde::Serialize` and `serde::Deserialize` on public domain,
//!   telemetry, and transport metadata types.
//!
//! # Examples
//! ```
//! use digibase::{RoiMask, Spectrum};
//!
//! let mut rois = RoiMask::new(4);
//! rois.set_range(1, 2);
//! let raw = rois.apply_to_counts(&[10, 20, 30, 40]);
//! let spectrum = Spectrum::from_raw_words(0, &raw);
//!
//! assert_eq!(spectrum.counts, vec![10, 20, 30, 40]);
//! assert_eq!(spectrum.roi_flags, vec![false, true, true, false]);
//! assert_eq!(spectrum.with_roi_bits(), raw);
//! ```

#[cfg(feature = "ascii")]
pub(crate) mod ascii_common;
pub mod error;
pub mod ethernet;
pub mod facade;
pub mod transport;
pub mod types;
pub mod usb;

pub use error::{DigiBaseError, Result};
pub use ethernet::{
    DigiBaseE, ETHERNET_INSIGHT_SAMPLES, EthernetAcquisition, EthernetAmp, EthernetDeviceInfo,
    EthernetDio, EthernetFlash, EthernetGate, EthernetGateMode, EthernetHv, EthernetInsight,
    EthernetInsightRoiSample, EthernetInsightTrigger, EthernetListMode, EthernetListStream,
    EthernetPresets, EthernetRawStatus, EthernetRegisters, EthernetRois, EthernetShaping,
    EthernetStabilizer, EthernetTelemetry, ListStream, MAX_LIST_CHUNK_WORDS, MAX_VIEW_CHANNELS,
    MMCMD_HEADER_LEN, decode_mm_cmd_header, encode_mm_cmd_header,
};
pub use facade::DigiBase;
pub use transport::{
    BoxFuture, DEFAULT_TCP_PORT, DEFAULT_UDP_DISCOVERY_PORT, DISCOVERY_PROBE, DISCOVERY_REPLY_LEN,
    DigiBaseUsbVariant, DiscoveredDevice, EthernetConfig, EthernetTransport, MockEthernetTransport,
    MockUsbTransport, PID_DIGIBASE, PID_DIGIBASE_RH, RecordedEthernetExchange, RecordedUsbExchange,
    UsbDeviceInfo, UsbFraming, UsbPipe, UsbTransport, VID_ORTEC, parse_discovery_reply,
};
#[cfg(feature = "usb")]
pub use transport::{DEFAULT_USB_TIMEOUT, NusbTransport};
#[cfg(feature = "ethernet")]
pub use transport::{TcpEthernetTransport, discover_udp, discover_udp_on};
#[cfg(feature = "ascii")]
pub use types::{AsciiResponse, format_status, ortec_checksum};
pub use types::{
    AcquisitionMode, AcquisitionState, AcquisitionStatus, COUNT_MASK, DeviceInfo,
    EthernetAcquisitionMode, HighVoltageStatus, InsightWaveform, ListBatch, ListEvent, Polarity,
    Presets, ROI_BIT, RetryPolicy, RoiMask, RoundedOutcome, Spectrum, StabilizerStatus,
    StabilizerWindow,
};
pub use usb::{
    DigiBaseUsb, FpgaBitstream, FpgaSource, HardwareState, SeuStatus, UsbAcquisition, UsbAmp,
    UsbAuxIo, UsbFpga, UsbHv, UsbInsight, UsbPresets, UsbPur, UsbRois, UsbStabilizer, UsbState,
};
