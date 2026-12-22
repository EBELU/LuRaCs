//! Stateful in-memory debug mocks for every supported detector client.
//!
//! Designed for `--debug` CLI sessions and UI testing so every driver's
//! settings schema, live-apply controls, and read/write round-trips can be
//! exercised without physical hardware.

mod digidart;
mod radiacode;
mod raysid;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use ::digidart::DigiDart;
use detective_x::{
    DetectiveUsbVariant, DetectiveX, DetectiveXHttp, DetectiveXUsb, MockHttpTransport,
    MockUsbTransport as DetectiveMockUsbTransport,
};
use digibase::{
    DigiBase, DigiBaseE, DigiBaseUsb, DigiBaseUsbVariant, MockEthernetTransport,
    MockUsbTransport as DigiBaseMockUsbTransport,
};

use crate::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::devices::ConnectedDriver;
use crate::devices::detective_x::DetectiveXDriver;
use crate::devices::digibase::DigiBaseDriver;
use crate::devices::digidart::DigiDartDriver;
use crate::devices::radiacode::RadiacodeDriver;
use crate::devices::raysid::RaysidDriver;
use crate::link::{DeviceLink, MockLink, ReconnectPolicy};
use crate::mock_client::MockDevice;

const ALL_DEBUG_MOCKS: [DebugMockKind; 8] = [
    DebugMockKind::Mock,
    DebugMockKind::Radiacode,
    DebugMockKind::Raysid,
    DebugMockKind::DigiBaseUsb,
    DebugMockKind::DigiBaseEthernet,
    DebugMockKind::DigiDart,
    DebugMockKind::DetectiveXHttp,
    DebugMockKind::DetectiveXUsb,
];

/// All supported detector client mock variants available via `--debug`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugMockKind {
    /// ORTEC `Detective-X` networked HTTP spectrometer (`MockHttpTransport`).
    DetectiveXHttp,
    /// ORTEC `Detective-X` USB spectrometer (`MockUsbTransport`).
    DetectiveXUsb,
    /// ORTEC `digiBASE-E` Ethernet MCA (`MockEthernetTransport`).
    DigiBaseEthernet,
    /// ORTEC `digiBASE` USB MCA (`MockUsbTransport`).
    DigiBaseUsb,
    /// ORTEC `digiDART` USB MCA (`MockTransport`).
    DigiDart,
    /// Generic built-in synthetic Cs-137 `MockDevice`.
    Mock,
    /// `RadiaCode-103G` backed by a stateful in-memory `VSFR`/spectrum link.
    Radiacode,
    /// `RaySID` backed by a stateful in-memory BLE settings/telemetry link.
    Raysid,
}

impl DebugMockKind {
    /// Returns every supported debug mock client in canonical display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &ALL_DEBUG_MOCKS
    }

    /// Returns the canonical CLI token for this mock client.
    #[must_use]
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::DetectiveXHttp => "detective-x",
            Self::DetectiveXUsb => "detective-x-usb",
            Self::DigiBaseEthernet => "digibase-e",
            Self::DigiBaseUsb => "digibase",
            Self::DigiDart => "digidart",
            Self::Mock => "mock",
            Self::Radiacode => "radiacode",
            Self::Raysid => "raysid",
        }
    }

    /// Returns the synthetic [`ConnectionType`] associated with this mock client.
    #[must_use]
    pub const fn connection_type(self) -> ConnectionType {
        match self {
            Self::DetectiveXHttp | Self::DigiBaseEthernet => ConnectionType::Network,
            Self::DetectiveXUsb | Self::DigiBaseUsb | Self::DigiDart => ConnectionType::Usb,
            Self::Mock | Self::Radiacode | Self::Raysid => ConnectionType::Ble,
        }
    }

    /// Returns a unique synthetic [`DeviceAddress`] for registering this mock client.
    #[must_use]
    pub fn debug_address(self) -> DeviceAddress {
        DeviceAddress::Other(format!("debug:{}", self.cli_name()))
    }

    /// Parses a comma-separated `--debug` client specification (`"all"` or specific client names).
    ///
    /// Duplicates are removed while preserving order.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error string when the specification is empty or contains an unknown token.
    pub fn parse_list(spec: &str) -> Result<Vec<Self>, String> {
        let mut out = Vec::new();
        for raw in spec.split(',') {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            if token.eq_ignore_ascii_case("all") {
                for &kind in Self::all() {
                    if !out.contains(&kind) {
                        out.push(kind);
                    }
                }
                continue;
            }
            let kind = Self::parse_single(token).ok_or_else(|| {
                format!(
                    "unknown --debug client {token:?}; expected \"all\" or one of: {}",
                    Self::all()
                        .iter()
                        .map(|item| item.cli_name())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            if !out.contains(&kind) {
                out.push(kind);
            }
        }
        if out.is_empty() {
            return Err("empty --debug client list".to_owned());
        }
        Ok(out)
    }

    /// Parses a single client token (case-insensitive, `-` and `_` interchangeable).
    #[must_use]
    pub fn parse_single(token: &str) -> Option<Self> {
        let normalized = token.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "mock" => Some(Self::Mock),
            "radiacode" | "rc" | "rc-103g" => Some(Self::Radiacode),
            "raysid" => Some(Self::Raysid),
            "digibase" | "digibase-usb" => Some(Self::DigiBaseUsb),
            "digibase-e" | "digibase-eth" | "digibase-ethernet" => Some(Self::DigiBaseEthernet),
            "digidart" => Some(Self::DigiDart),
            "detective-x" | "detective" | "detective-x-http" => Some(Self::DetectiveXHttp),
            "detective-x-usb" | "detective-usb" => Some(Self::DetectiveXUsb),
            _ => None,
        }
    }
}

impl fmt::Display for DebugMockKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cli_name())
    }
}

/// Constructs a ready-to-run stateful [`ConnectedDriver`] for `kind` without physical hardware.
#[must_use]
pub fn connect_debug_mock(kind: DebugMockKind) -> ConnectedDriver {
    match kind {
        DebugMockKind::Mock => ConnectedDriver {
            driver: Box::new(MockDevice::new(
                DeviceAddress::Other("MockClient".to_owned()),
                ConnectionType::Ble,
            )),
            link: Box::new(MockLink::ble_mock("DEBUG:MockClient")),
        },
        DebugMockKind::Radiacode => {
            let link: Arc<dyn DeviceLink> =
                Arc::new(radiacode::MockRadiacodeLink::new("DEBUG:RadiaCode-103G"));
            let driver = RadiacodeDriver::new(Arc::clone(&link), "RadiaCode-103G (Debug)");
            ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            }
        }
        DebugMockKind::Raysid => {
            let link: Arc<dyn DeviceLink> = Arc::new(raysid::MockRaysidLink::new("DEBUG:RaySID"));
            let driver = RaysidDriver::new(Arc::clone(&link), "RaySID (Debug)");
            ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            }
        }
        DebugMockKind::DigiBaseUsb => connect_digibase_mock(true),
        DebugMockKind::DigiBaseEthernet => connect_digibase_mock(false),
        DebugMockKind::DigiDart => connect_digidart_mock(),
        DebugMockKind::DetectiveXHttp => connect_detective_x_mock(true),
        DebugMockKind::DetectiveXUsb => connect_detective_x_mock(false),
    }
}

fn connect_detective_x_mock(use_http: bool) -> ConnectedDriver {
    let (client, name, link_name) = if use_http {
        let transport = MockHttpTransport::new("127.0.0.1");
        let mut spectrum = vec![1.0_f64; 0x4000];
        if let Some(slot) = spectrum.get_mut(3_308) {
            *slot = 500.0_f64;
        }
        transport.set_spectrum(spectrum, "PT10S", "PT10.2S");
        (
            DetectiveX::Http(DetectiveXHttp::from_transport(Box::new(transport))),
            "Detective-X HTTP (Debug)",
            "DEBUG:Detective-X-HTTP",
        )
    } else {
        let transport = DetectiveMockUsbTransport::new(DetectiveUsbVariant::DetectiveX)
            .with_serial("DEBUG-DX-USB");
        (
            DetectiveX::Usb(DetectiveXUsb::from_transport(Box::new(transport))),
            "Detective-X USB (Debug)",
            "DEBUG:Detective-X-USB",
        )
    };
    let driver = DetectiveXDriver::from_client_with_link_name(client, name, link_name, false);
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

fn connect_digibase_mock(use_usb: bool) -> ConnectedDriver {
    let (client, name, link_name, policy) = if use_usb {
        let transport = DigiBaseMockUsbTransport::new(DigiBaseUsbVariant::Standard)
            .with_serial("DEBUG-DB-USB");
        (
            DigiBase::from(DigiBaseUsb::from_transport(
                transport,
                DigiBaseUsbVariant::Standard,
            )),
            "digiBASE USB (Debug)",
            "DEBUG:digiBASE-USB",
            ReconnectPolicy::never(),
        )
    } else {
        (
            DigiBase::from(DigiBaseE::from_transport(MockEthernetTransport::new())),
            "digiBASE-E (Debug)",
            "DEBUG:digiBASE-E",
            ReconnectPolicy::network_default(),
        )
    };
    let driver = DigiBaseDriver::from_client(client, name, link_name, policy);
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

fn connect_digidart_mock() -> ConnectedDriver {
    let transport: Box<dyn ::digidart::Transport> =
        Box::new(digidart::MockDigiDartTransport::default());
    let client = DigiDart::from_transport(transport);
    let driver = DigiDartDriver::from_client(
        client,
        "digiDART (Debug)",
        "DEBUG:digiDART",
        ConnectionType::Usb,
    );
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}
