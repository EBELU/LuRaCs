//! Object-safe async transport traits and connection/discovery metadata types.
//!
//! Two wire engines are abstracted here so higher layers and unit tests work identically
//! against real hardware (`nusb` / `tokio::net`) and in-memory mocks:
//! - [`UsbTransport`] for USB `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`),
//!   explicitly modeling the USB bulk pipe (`FullSpeed` vs `HighSpeed`) and framing
//!   (`SendCommandZlp` vs `UsbDialogPadByte`) rules.
//! - [`EthernetTransport`] for Ethernet `digiBASE-E` TCP `MMCmd` framing (port `41598`) and
//!   UDP broadcast discovery (port `25122`).

#[cfg(feature = "ethernet")]
pub mod ethernet;
pub mod mock;
#[cfg(feature = "usb")]
pub mod usb;

use std::net::IpAddr;
use std::pin::Pin;
use std::time::Duration;

use crate::error::{DigiBaseError, Result};
use crate::types::RetryPolicy;

#[cfg(feature = "ethernet")]
pub use ethernet::{
    MMCMD_HEADER_LEN, TcpEthernetTransport, discover_udp, discover_udp_on, encode_mm_cmd_header,
};
pub use mock::{
    MockEthernetTransport, MockUsbTransport, RecordedEthernetExchange, RecordedUsbExchange,
    default_usb_hardware_state_bytes,
};
#[cfg(feature = "usb")]
pub use usb::{DEFAULT_USB_TIMEOUT, NusbTransport};

/// ORTEC USB Vendor ID (`0x0A2D`).
pub const VID_ORTEC: u16 = 0x0A2D;

/// USB Product ID for the standard ORTEC `digiBASE` (`0x000F`).
pub const PID_DIGIBASE: u16 = 0x000F;

/// USB Product ID for the radiation-hardened ORTEC `digiBASE-RH` (`0x001F`).
pub const PID_DIGIBASE_RH: u16 = 0x001F;

/// Default TCP control/data port for Ethernet `digiBASE-E` (`41598` / `0xA27E`).
pub const DEFAULT_TCP_PORT: u16 = 41598;

/// Default UDP broadcast discovery port for Ethernet `digiBASE-E` (`25122` / `0x6222`).
pub const DEFAULT_UDP_DISCOVERY_PORT: u16 = 25122;

/// 9-byte UDP broadcast discovery probe (`"DIGIBASE\0"`, including trailing NUL).
pub const DISCOVERY_PROBE: &[u8] = b"DIGIBASE\0";

/// Expected byte length of a `digiBASE-E` UDP discovery or TCP `0x2714` device-info reply (`0x68`).
pub const DISCOVERY_REPLY_LEN: usize = 104;

/// Heap-allocated, `Send` boxed future used to keep transport traits dyn-compatible.
pub type BoxFuture<'fut, T> = Pin<Box<dyn Future<Output = T> + Send + 'fut>>;

/// Object-safe async transport for USB `digiBASE` and `digiBASE-RH` devices.
pub trait UsbTransport: Send + Sync {
    /// Executes a bulk OUT/IN exchange on `pipe` using the specified `framing` rule, reading
    /// up to `max_rx_len` bytes in reply.
    fn exchange<'fut>(
        &'fut mut self,
        pipe: UsbPipe,
        framing: UsbFraming,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>>;

    /// Returns the USB serial-number string descriptor, if available.
    fn serial_number(&self) -> Option<&str>;

    /// Returns the hardware variant (`Standard` or `RadiationHardened`) of this device.
    fn variant(&self) -> DigiBaseUsbVariant;
}

impl<T: UsbTransport + ?Sized> UsbTransport for Box<T> {
    fn exchange<'fut>(
        &'fut mut self,
        pipe: UsbPipe,
        framing: UsbFraming,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        (**self).exchange(pipe, framing, tx, max_rx_len)
    }

    fn serial_number(&self) -> Option<&str> {
        (**self).serial_number()
    }

    fn variant(&self) -> DigiBaseUsbVariant {
        (**self).variant()
    }
}

/// Object-safe async transport for Ethernet `digiBASE-E` TCP `MMCmd` exchanges.
pub trait EthernetTransport: Send + Sync {
    /// Sends a 6-byte big-endian `MMCmd` header plus `payload` and reads `expected_rx_len`
    /// raw response bytes.
    ///
    /// Automatic reconnect-and-retry is permitted only when `retry` is [`RetryPolicy::Idempotent`].
    /// `timeout_override` allows long-running operations (such as FPGA recovery `0x2713`, which
    /// requires a 20 s receive timeout) to override the transport's default I/O timeout.
    fn mm_cmd<'fut>(
        &'fut mut self,
        cmd_id: u16,
        payload: &'fut [u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
        timeout_override: Option<Duration>,
    ) -> BoxFuture<'fut, Result<Vec<u8>>>;

    /// Returns a human-readable peer description (for example, `"192.168.1.50:41598"`).
    fn peer_description(&self) -> String;
}

impl<T: EthernetTransport + ?Sized> EthernetTransport for Box<T> {
    fn mm_cmd<'fut>(
        &'fut mut self,
        cmd_id: u16,
        payload: &'fut [u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
        timeout_override: Option<Duration>,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        (**self).mm_cmd(cmd_id, payload, expected_rx_len, retry, timeout_override)
    }

    fn peer_description(&self) -> String {
        (**self).peer_description()
    }
}

/// Hardware variant of a USB `digiBASE` unit identified by its USB Product ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DigiBaseUsbVariant {
    /// Radiation-hardened ORTEC `digiBASE-RH` (`VID 0x0A2D`, `PID 0x001F`, `digiBaseRH.rbf`).
    RadiationHardened,
    /// Standard ORTEC `digiBASE` (`VID 0x0A2D`, `PID 0x000F`, `digiBase.rbf`).
    Standard,
}

impl DigiBaseUsbVariant {
    /// Resolves a USB Product ID into a [`DigiBaseUsbVariant`], returning `None` if unknown.
    #[must_use]
    pub const fn from_pid(pid: u16) -> Option<Self> {
        match pid {
            PID_DIGIBASE => Some(Self::Standard),
            PID_DIGIBASE_RH => Some(Self::RadiationHardened),
            _ => None,
        }
    }

    /// Returns the USB pipe pair used for MCA opcodes (`0x00`, `0x01`, `0x03`, `0x04`, `0x80`).
    ///
    /// FPGA loading and RH full-speed dialog opcodes always use [`UsbPipe::FullSpeed`]
    /// on both variants.
    #[must_use]
    pub const fn mca_pipe(self) -> UsbPipe {
        match self {
            Self::Standard => UsbPipe::FullSpeed,
            Self::RadiationHardened => UsbPipe::HighSpeed,
        }
    }

    /// Returns the canonical human-readable model name for this variant.
    #[must_use]
    pub const fn model_name(self) -> &'static str {
        match self {
            Self::Standard => "digiBASE",
            Self::RadiationHardened => "digiBASE-RH",
        }
    }

    /// Returns the USB Product ID corresponding to this variant.
    #[must_use]
    pub const fn pid(self) -> u16 {
        match self {
            Self::Standard => PID_DIGIBASE,
            Self::RadiationHardened => PID_DIGIBASE_RH,
        }
    }

    /// Returns the Altera passive-serial `.rbf` bitstream filename expected by this variant.
    #[must_use]
    pub const fn rbf_filename(self) -> &'static str {
        match self {
            Self::Standard => "digiBase.rbf",
            Self::RadiationHardened => "digiBaseRH.rbf",
        }
    }
}

/// Bulk USB pipe pair selected for a `digiBASE` / `digiBASE-RH` transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UsbPipe {
    /// Full-Speed bulk pipes (1st Bulk OUT / 1st Bulk IN): all Standard opcodes, plus RH
    /// FPGA (`0x04`, `0x05`, `0x06`, `0x11`), version (`0x12`), and SEU (`0x13`) opcodes.
    FullSpeed,
    /// High-Speed bulk pipes (2nd Bulk OUT / 2nd Bulk IN): RH MCA opcodes (`0x00`, `0x01`,
    /// `0x03`, `0x04` `ClearData`, `0x80` `GetData`).
    HighSpeed,
}

/// Low-level USB bulk OUT/IN framing rule for 64-byte packet boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UsbFraming {
    /// USB bulk command framing: sends a 0-byte Zero-Length Packet (ZLP)
    /// after OUT whenever `tx.len() % 64 == 0`, and synthesizes a 1-byte `[0x01]` reply when
    /// a [`UsbPipe::HighSpeed`] IN transfer returns 0 bytes.
    SendCommandZlp,
    /// Full-speed dialog framing: appends a single `0x00` pad byte to OUT
    /// whenever `tx.len() % 64 == 0` instead of issuing a ZLP (used by RH Full-Speed dialog
    /// opcodes).
    UsbDialogPadByte,
}

/// Metadata returned when enumerating connected USB `digiBASE` / `digiBASE-RH` devices.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbDeviceInfo {
    /// USB Product ID (`0x000F` or `0x001F`).
    pub product_id: u16,
    /// USB product string descriptor, if present.
    pub product_string: Option<String>,
    /// USB serial-number string descriptor, if present.
    pub serial_number: Option<String>,
    /// Identified hardware variant (`Standard` or `RadiationHardened`).
    pub variant: DigiBaseUsbVariant,
    /// USB Vendor ID (`0x0A2D` for ORTEC).
    pub vendor_id: u16,
}

/// Connection, timeout, and retry configuration for Ethernet `digiBASE-E` TCP links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EthernetConfig {
    /// TCP connect timeout (defaults to 4 seconds).
    pub connect_timeout: Duration,
    /// Default per-command I/O timeout (defaults to 2 seconds).
    pub io_timeout: Duration,
    /// Maximum automatic reconnect-and-retry attempts for [`RetryPolicy::Idempotent`] commands
    /// (defaults to `1`).
    pub max_retries: usize,
    /// TCP port on the `digiBASE-E` device (defaults to [`DEFAULT_TCP_PORT`] = `41598`).
    pub port: u16,
}

impl Default for EthernetConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(4),
            io_timeout: Duration::from_secs(2),
            max_retries: 1,
            port: DEFAULT_TCP_PORT,
        }
    }
}

/// Ethernet `digiBASE-E` device discovered via UDP broadcast (port `25122`) or TCP `0x2714`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DiscoveredDevice {
    /// IP address from which the discovery response originated.
    pub addr: IpAddr,
    /// 6-byte IEEE Ethernet MAC address extracted from bytes `26..32`.
    pub mac_address: [u8; 6],
    /// NUL-terminated ASCII device name extracted from bytes `10..26` (e.g. `"DIGIBASEE"`).
    pub name: String,
    /// Complete raw 104-byte (`0x68`) device-info packet.
    pub raw_response: Vec<u8>,
    /// TCP port for subsequent `MMCmd` connections (typically [`DEFAULT_TCP_PORT`]).
    pub tcp_port: u16,
}

impl DiscoveredDevice {
    /// Formats [`Self::mac_address`] as a colon-separated lowercase hexadecimal string.
    #[must_use]
    pub fn mac_string(&self) -> String {
        let [b0, b1, b2, b3, b4, b5] = self.mac_address;
        format!("{b0:02x}:{b1:02x}:{b2:02x}:{b3:02x}:{b4:02x}:{b5:02x}")
    }
}

/// Parses a 104-byte (`0x68`) `digiBASE-E` device-info payload received via UDP port `25122`
/// or TCP `MMCmd(0x2714)`.
///
/// Extracts the NUL-terminated ASCII device name from `packet[10..26]` (for example,
/// `"DIGIBASEE"`) and the 6-byte IEEE MAC address from `packet[26..32]`.
///
/// # Errors
/// Returns [`DigiBaseError::Protocol`] if `packet.len() != 104`.
pub fn parse_discovery_reply(
    addr: IpAddr,
    tcp_port: u16,
    packet: &[u8],
) -> Result<DiscoveredDevice> {
    if packet.len() != DISCOVERY_REPLY_LEN {
        return Err(DigiBaseError::Protocol(format!(
            "expected {DISCOVERY_REPLY_LEN}-byte digiBASE-E discovery reply, got {} bytes",
            packet.len()
        )));
    }
    let Some(name_field) = packet.get(10..26) else {
        return Err(DigiBaseError::Protocol(
            "missing name field in discovery reply".to_owned(),
        ));
    };
    let name_len = name_field
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name_field.len());
    let name =
        String::from_utf8_lossy(name_field.get(..name_len).unwrap_or(name_field)).into_owned();

    let mut mac_address = [0_u8; 6];
    if let Some(mac_slice) = packet.get(26..32) {
        mac_address.copy_from_slice(mac_slice);
    }

    Ok(DiscoveredDevice {
        addr,
        mac_address,
        name,
        raw_response: packet.to_vec(),
        tcp_port,
    })
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    struct DummyUsb {
        serial: Option<String>,
        variant: DigiBaseUsbVariant,
    }

    impl UsbTransport for DummyUsb {
        fn exchange<'fut>(
            &'fut mut self,
            _pipe: UsbPipe,
            _framing: UsbFraming,
            tx: &'fut [u8],
            _max_rx_len: usize,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            let reply = tx.to_vec();
            Box::pin(async move { Ok(reply) })
        }

        fn serial_number(&self) -> Option<&str> {
            self.serial.as_deref()
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    struct DummyEthernet {
        peer: String,
    }

    impl EthernetTransport for DummyEthernet {
        fn mm_cmd<'fut>(
            &'fut mut self,
            cmd_id: u16,
            payload: &'fut [u8],
            expected_rx_len: usize,
            _retry: RetryPolicy,
            _timeout_override: Option<Duration>,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            let mut reply = cmd_id.to_be_bytes().to_vec();
            reply.extend_from_slice(payload);
            reply.resize(expected_rx_len, 0);
            Box::pin(async move { Ok(reply) })
        }

        fn peer_description(&self) -> String {
            self.peer.clone()
        }
    }

    #[test]
    fn usb_variant_constants_and_mappings_match_protocol() {
        assert_eq!(VID_ORTEC, 0x0A2D);
        assert_eq!(PID_DIGIBASE, 0x000F);
        assert_eq!(PID_DIGIBASE_RH, 0x001F);

        assert_eq!(
            DigiBaseUsbVariant::from_pid(0x000F),
            Some(DigiBaseUsbVariant::Standard)
        );
        assert_eq!(
            DigiBaseUsbVariant::from_pid(0x001F),
            Some(DigiBaseUsbVariant::RadiationHardened)
        );
        assert_eq!(DigiBaseUsbVariant::from_pid(0x0005), None);

        assert_eq!(DigiBaseUsbVariant::Standard.pid(), 0x000F);
        assert_eq!(DigiBaseUsbVariant::Standard.rbf_filename(), "digiBase.rbf");
        assert_eq!(DigiBaseUsbVariant::Standard.mca_pipe(), UsbPipe::FullSpeed);
        assert_eq!(DigiBaseUsbVariant::Standard.model_name(), "digiBASE");

        assert_eq!(DigiBaseUsbVariant::RadiationHardened.pid(), 0x001F);
        assert_eq!(
            DigiBaseUsbVariant::RadiationHardened.rbf_filename(),
            "digiBaseRH.rbf"
        );
        assert_eq!(
            DigiBaseUsbVariant::RadiationHardened.mca_pipe(),
            UsbPipe::HighSpeed
        );
        assert_eq!(
            DigiBaseUsbVariant::RadiationHardened.model_name(),
            "digiBASE-RH"
        );
    }

    #[test]
    fn ethernet_config_defaults_and_discovered_device_mac() {
        let cfg = EthernetConfig::default();
        assert_eq!(cfg.connect_timeout, Duration::from_secs(4));
        assert_eq!(cfg.io_timeout, Duration::from_secs(2));
        assert_eq!(cfg.max_retries, 1);
        assert_eq!(cfg.port, 41598);
        assert_eq!(DEFAULT_TCP_PORT, 41598);
        assert_eq!(DEFAULT_UDP_DISCOVERY_PORT, 25122);
        assert_eq!(DISCOVERY_PROBE, b"DIGIBASE\0");

        let usb_info = UsbDeviceInfo {
            variant: DigiBaseUsbVariant::Standard,
            vendor_id: VID_ORTEC,
            product_id: PID_DIGIBASE,
            serial_number: Some("10001".to_owned()),
            product_string: Some("digiBASE".to_owned()),
        };
        assert_eq!(usb_info.vendor_id, VID_ORTEC);
        assert_eq!(usb_info.product_id, PID_DIGIBASE);
        assert_eq!(usb_info.variant, DigiBaseUsbVariant::Standard);
        assert_eq!(usb_info.serial_number.as_deref(), Some("10001"));
        assert_eq!(usb_info.product_string.as_deref(), Some("digiBASE"));

        let dev = DiscoveredDevice {
            addr: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            tcp_port: DEFAULT_TCP_PORT,
            name: "DIGIBASEE".to_owned(),
            mac_address: [0x00, 0x0A, 0x2D, 0x12, 0x34, 0xEF],
            raw_response: vec![0; 104],
        };
        assert_eq!(dev.mac_string(), "00:0a:2d:12:34:ef");
    }

    #[test]
    fn parse_discovery_reply_extracts_name_and_mac_and_rejects_wrong_length() {
        let mut pkt = [0_u8; DISCOVERY_REPLY_LEN];
        pkt[10..19].copy_from_slice(b"DIGIBASEE");
        pkt[26..32].copy_from_slice(&[0x00, 0x0A, 0x2D, 0xDE, 0xAD, 0xBE]);

        let parsed = parse_discovery_reply(
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
            DEFAULT_TCP_PORT,
            &pkt,
        )
        .unwrap();
        assert_eq!(parsed.addr, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)));
        assert_eq!(parsed.tcp_port, DEFAULT_TCP_PORT);
        assert_eq!(parsed.name, "DIGIBASEE");
        assert_eq!(parsed.mac_address, [0x00, 0x0A, 0x2D, 0xDE, 0xAD, 0xBE]);
        assert_eq!(parsed.raw_response, pkt);

        assert!(matches!(
            parse_discovery_reply(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_TCP_PORT, &[0; 103]),
            Err(DigiBaseError::Protocol(_))
        ));
        assert!(matches!(
            parse_discovery_reply(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_TCP_PORT, &[0; 105]),
            Err(DigiBaseError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn transport_traits_are_object_safe_and_box_forwards_calls() {
        let mut usb: Box<dyn UsbTransport> = Box::new(DummyUsb {
            variant: DigiBaseUsbVariant::RadiationHardened,
            serial: Some("RH-001".to_owned()),
        });
        assert_eq!(usb.variant(), DigiBaseUsbVariant::RadiationHardened);
        assert_eq!(usb.serial_number(), Some("RH-001"));
        let usb_reply = usb
            .exchange(
                UsbPipe::FullSpeed,
                UsbFraming::UsbDialogPadByte,
                &[0x06, 0x00, 0x02, 0x00],
                2,
            )
            .await
            .unwrap();
        assert_eq!(usb_reply, vec![0x06, 0x00, 0x02, 0x00]);

        let mut eth: Box<dyn EthernetTransport> = Box::new(DummyEthernet {
            peer: "127.0.0.1:41598".to_owned(),
        });
        assert_eq!(eth.peer_description(), "127.0.0.1:41598");
        let eth_reply = eth
            .mm_cmd(
                0x2713,
                &[],
                4,
                RetryPolicy::Idempotent,
                Some(Duration::from_secs(20)),
            )
            .await
            .unwrap();
        assert_eq!(eth_reply, vec![0x27, 0x13, 0x00, 0x00]);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_transport_metadata_types() {
        let usb_info = UsbDeviceInfo {
            variant: DigiBaseUsbVariant::Standard,
            vendor_id: VID_ORTEC,
            product_id: PID_DIGIBASE,
            serial_number: Some("10042".to_owned()),
            product_string: Some("digiBASE".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<UsbDeviceInfo>(&serde_json::to_string(&usb_info).unwrap())
                .unwrap(),
            usb_info
        );

        let cfg = EthernetConfig::default();
        assert_eq!(
            serde_json::from_str::<EthernetConfig>(&serde_json::to_string(&cfg).unwrap()).unwrap(),
            cfg
        );

        let discovered = DiscoveredDevice {
            addr: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            tcp_port: DEFAULT_TCP_PORT,
            name: "DIGIBASEE".to_owned(),
            mac_address: [1, 2, 3, 4, 5, 6],
            raw_response: vec![0xAA; 104],
        };
        assert_eq!(
            serde_json::from_str::<DiscoveredDevice>(&serde_json::to_string(&discovered).unwrap())
                .unwrap(),
            discovered
        );
    }
}
