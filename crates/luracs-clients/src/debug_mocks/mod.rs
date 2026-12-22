//! Stateful in-memory debug mocks for every supported detector client variant.
//!
//! Designed for `--debug` CLI sessions and UI testing so every driver variant's
//! settings schema, live-apply controls, and statistically converging nuclide
//! spectra can be exercised without physical hardware.

mod digidart;
mod identifinder;
mod ortec;
mod radiacode;
mod raysid;
mod synth;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use ::digidart::{DigiDart, DigiDartModel, TransportKind};
use detective_x::{DetectiveUsbVariant, DetectiveX, DetectiveXHttp, DetectiveXUsb};
use digibase::{DigiBase, DigiBaseE, DigiBaseUsb, DigiBaseUsbVariant};

use crate::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::devices::ConnectedDriver;
use crate::devices::detective_x::DetectiveXDriver;
use crate::devices::digibase::DigiBaseDriver;
use crate::devices::digidart::DigiDartDriver;
use crate::devices::radiacode::RadiacodeDriver;
use crate::devices::raysid::RaysidDriver;
use crate::link::{DeviceLink, MockLink, ReconnectPolicy};
use crate::mock_client::MockDevice;

use ortec::{
    LiveDetectiveHttpTransport, LiveDetectiveUsbTransport, LiveDigiBaseEthernetTransport,
    LiveDigiBaseUsbTransport,
};
use radiacode::RadiacodeMockSpec;
use synth::{NuclidePreset, SamplerConfig};

const ALL_DEBUG_MOCKS: [DebugMockKind; 18] = [
    DebugMockKind::Mock,
    DebugMockKind::Radiacode101,
    DebugMockKind::Radiacode102,
    DebugMockKind::Radiacode103,
    DebugMockKind::Radiacode103G,
    DebugMockKind::Radiacode110,
    DebugMockKind::RadiacodeZero,
    DebugMockKind::Raysid,
    DebugMockKind::DigiBaseUsb,
    DebugMockKind::DigiBaseRh,
    DebugMockKind::DigiBaseEthernet,
    DebugMockKind::DigiDart,
    DebugMockKind::DigiDartLf,
    DebugMockKind::DigiDartSerial,
    DebugMockKind::DetectiveXHttp,
    DebugMockKind::DetectiveXUsb,
    DebugMockKind::MicroDetectiveUsb,
    DebugMockKind::Identifinder400,
];

/// All supported detector client mock variants available via `--debug`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugMockKind {
    /// ORTEC `Detective-X` networked HTTP spectrometer (`16384ch` HPGe, Co-60).
    DetectiveXHttp,
    /// ORTEC `Detective-X` USB spectrometer (`16384ch` HPGe, Eu-152).
    DetectiveXUsb,
    /// ORTEC `digiBASE-E` Ethernet MCA (`4096ch` NaI, Eu-152).
    DigiBaseEthernet,
    /// ORTEC `digiBASE-RH` radiation-hardened USB MCA (`1024ch` NaI, Ba-133).
    DigiBaseRh,
    /// ORTEC `digiBASE` standard USB MCA (`1024ch` NaI, Co-60).
    DigiBaseUsb,
    /// ORTEC `digiDART` USB MCA (`4096ch`, Cs-137 + K-40).
    DigiDart,
    /// ORTEC `digiDART-LF` USB MCA (`2048ch`, Na-22).
    DigiDartLf,
    /// ORTEC `digiDART` RS-232 serial MCA (`4096ch`, Am-241 + Cs-137).
    DigiDartSerial,
    /// FLIR `identiFINDER R400` networked spectrometer (`1024ch` NaI, Cs-137 + Co-60).
    Identifinder400,
    /// ORTEC legacy `MicroDetective` USB HPGe spectrometer (`8192ch`, Ba-133).
    MicroDetectiveUsb,
    /// Generic built-in synthetic Cs-137 `MockDevice`.
    Mock,
    /// `RadiaCode-101` CsI spectrometer (`1024ch`, Cs-137).
    Radiacode101,
    /// `RadiaCode-102` CsI spectrometer (`1024ch`, Co-60).
    Radiacode102,
    /// `RadiaCode-103` CsI spectrometer (`1024ch`, Ba-133).
    Radiacode103,
    /// `RadiaCode-103G` GAGG spectrometer (`1024ch`, Eu-152).
    Radiacode103G,
    /// `RadiaCode-110` large-crystal CsI spectrometer (`1024ch`, Na-22).
    Radiacode110,
    /// `RadiaCode Zero` (`RC-410`) screenless dosimeter-only unit (`0ch`).
    RadiacodeZero,
    /// `RaySID` BLE CsI(Tl) spectrometer (`1800ch`, Cs-137).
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
            Self::DigiBaseRh => "digibase-rh",
            Self::DigiBaseUsb => "digibase",
            Self::DigiDart => "digidart",
            Self::DigiDartLf => "digidart-lf",
            Self::DigiDartSerial => "digidart-serial",
            Self::Identifinder400 => "identifinder",
            Self::MicroDetectiveUsb => "micro-detective",
            Self::Mock => "mock",
            Self::Radiacode101 => "radiacode-101",
            Self::Radiacode102 => "radiacode-102",
            Self::Radiacode103 => "radiacode-103",
            Self::Radiacode103G => "radiacode-103g",
            Self::Radiacode110 => "radiacode-110",
            Self::RadiacodeZero => "radiacode-zero",
            Self::Raysid => "raysid",
        }
    }

    /// Returns the synthetic [`ConnectionType`] associated with this mock client.
    #[must_use]
    pub const fn connection_type(self) -> ConnectionType {
        match self {
            Self::DetectiveXHttp | Self::DigiBaseEthernet | Self::Identifinder400 => {
                ConnectionType::Network
            }
            Self::DigiDartSerial => ConnectionType::Serial,
            Self::DetectiveXUsb
            | Self::DigiBaseRh
            | Self::DigiBaseUsb
            | Self::DigiDart
            | Self::DigiDartLf
            | Self::MicroDetectiveUsb => ConnectionType::Usb,
            Self::Mock
            | Self::Radiacode101
            | Self::Radiacode102
            | Self::Radiacode103
            | Self::Radiacode103G
            | Self::Radiacode110
            | Self::RadiacodeZero
            | Self::Raysid => ConnectionType::Ble,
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
            "radiacode-101" | "rc-101" => Some(Self::Radiacode101),
            "radiacode-102" | "rc-102" => Some(Self::Radiacode102),
            "radiacode-103" | "rc-103" => Some(Self::Radiacode103),
            "radiacode" | "radiacode-103g" | "rc" | "rc-103g" => Some(Self::Radiacode103G),
            "radiacode-110" | "rc-110" => Some(Self::Radiacode110),
            "radiacode-zero" | "rc-410" | "rc-zero" => Some(Self::RadiacodeZero),
            "raysid" => Some(Self::Raysid),
            "digibase" | "digibase-usb" => Some(Self::DigiBaseUsb),
            "digibase-rh" => Some(Self::DigiBaseRh),
            "digibase-e" | "digibase-eth" | "digibase-ethernet" => Some(Self::DigiBaseEthernet),
            "digidart" => Some(Self::DigiDart),
            "digidart-lf" => Some(Self::DigiDartLf),
            "digidart-serial" => Some(Self::DigiDartSerial),
            "detective-x" | "detective" | "detective-x-http" => Some(Self::DetectiveXHttp),
            "detective-x-usb" | "detective-usb" => Some(Self::DetectiveXUsb),
            "micro-detective" | "microdetective" => Some(Self::MicroDetectiveUsb),
            "identifinder" | "identifinder-400" | "r400" => Some(Self::Identifinder400),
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
        DebugMockKind::Radiacode101
        | DebugMockKind::Radiacode102
        | DebugMockKind::Radiacode103
        | DebugMockKind::Radiacode103G
        | DebugMockKind::Radiacode110
        | DebugMockKind::RadiacodeZero => connect_radiacode_mock(kind),
        DebugMockKind::Raysid => {
            let link: Arc<dyn DeviceLink> = Arc::new(raysid::MockRaysidLink::new("DEBUG:RaySID"));
            let driver = RaysidDriver::new(Arc::clone(&link), "RaySID (Debug)");
            ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            }
        }
        DebugMockKind::DigiBaseUsb
        | DebugMockKind::DigiBaseRh
        | DebugMockKind::DigiBaseEthernet => connect_digibase_mock(kind),
        DebugMockKind::DigiDart | DebugMockKind::DigiDartLf | DebugMockKind::DigiDartSerial => {
            connect_digidart_mock(kind)
        }
        DebugMockKind::DetectiveXHttp
        | DebugMockKind::DetectiveXUsb
        | DebugMockKind::MicroDetectiveUsb => connect_detective_x_mock(kind),
        DebugMockKind::Identifinder400 => identifinder::connect_identifinder_mock(),
    }
}

fn connect_detective_x_mock(kind: DebugMockKind) -> ConnectedDriver {
    let (client, name, link_name) = match kind {
        DebugMockKind::DetectiveXHttp => {
            let transport = LiveDetectiveHttpTransport::new(
                "127.0.0.1",
                SamplerConfig {
                    calib: [0.0_f64, 0.2_f64, 0.0_f64],
                    channels: 0x4000,
                    fwhm_at_662_kev: 2.2_f64,
                    mean_cps: 220.0_f64,
                    nuclide: NuclidePreset::Co60,
                    seed: 0xDE7E_0001,
                },
            );
            (
                DetectiveX::Http(DetectiveXHttp::from_transport(Box::new(transport))),
                "Detective-X HTTP (Debug)",
                "DEBUG:Detective-X-HTTP",
            )
        }
        DebugMockKind::MicroDetectiveUsb => {
            let transport = LiveDetectiveUsbTransport::new(
                DetectiveUsbVariant::MicroDetective,
                "DEBUG-MDX-USB",
                SamplerConfig {
                    calib: [0.0_f64, 0.36_f64, 0.0_f64],
                    channels: 0x2000,
                    fwhm_at_662_kev: 2.5_f64,
                    mean_cps: 190.0_f64,
                    nuclide: NuclidePreset::Ba133,
                    seed: 0xDE7E_0003,
                },
            );
            (
                DetectiveX::Usb(DetectiveXUsb::from_transport(Box::new(transport))),
                "MicroDetective USB (Debug)",
                "DEBUG:MicroDetective-USB",
            )
        }
        DebugMockKind::DetectiveXUsb
        | DebugMockKind::DigiBaseEthernet
        | DebugMockKind::DigiBaseRh
        | DebugMockKind::DigiBaseUsb
        | DebugMockKind::DigiDart
        | DebugMockKind::DigiDartLf
        | DebugMockKind::DigiDartSerial
        | DebugMockKind::Identifinder400
        | DebugMockKind::Mock
        | DebugMockKind::Radiacode101
        | DebugMockKind::Radiacode102
        | DebugMockKind::Radiacode103
        | DebugMockKind::Radiacode103G
        | DebugMockKind::Radiacode110
        | DebugMockKind::RadiacodeZero
        | DebugMockKind::Raysid => {
            let transport = LiveDetectiveUsbTransport::new(
                DetectiveUsbVariant::DetectiveX,
                "DEBUG-DX-USB",
                SamplerConfig {
                    calib: [0.0_f64, 0.2_f64, 0.0_f64],
                    channels: 0x4000,
                    fwhm_at_662_kev: 2.2_f64,
                    mean_cps: 220.0_f64,
                    nuclide: NuclidePreset::Eu152,
                    seed: 0xDE7E_0002,
                },
            );
            (
                DetectiveX::Usb(DetectiveXUsb::from_transport(Box::new(transport))),
                "Detective-X USB (Debug)",
                "DEBUG:Detective-X-USB",
            )
        }
    };
    let driver = DetectiveXDriver::from_client_with_link_name(client, name, link_name, false);
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

fn connect_digibase_mock(kind: DebugMockKind) -> ConnectedDriver {
    let (client, name, link_name, policy) = match kind {
        DebugMockKind::DigiBaseRh => {
            let transport = LiveDigiBaseUsbTransport::new(
                DigiBaseUsbVariant::RadiationHardened,
                "DEBUG-DB-RH",
                SamplerConfig {
                    calib: [0.0_f64, 2.0_f64, 0.0_f64],
                    channels: 1024,
                    fwhm_at_662_kev: 48.0_f64,
                    mean_cps: 160.0_f64,
                    nuclide: NuclidePreset::Ba133,
                    seed: 0xDB00_0002,
                },
            );
            (
                DigiBase::from(DigiBaseUsb::from_transport(
                    transport,
                    DigiBaseUsbVariant::RadiationHardened,
                )),
                "digiBASE-RH USB (Debug)",
                "DEBUG:digiBASE-RH",
                ReconnectPolicy::never(),
            )
        }
        DebugMockKind::DigiBaseEthernet => {
            let transport = LiveDigiBaseEthernetTransport::new(SamplerConfig {
                calib: [0.0_f64, 0.5_f64, 0.0_f64],
                channels: 4096,
                fwhm_at_662_kev: 46.0_f64,
                mean_cps: 175.0_f64,
                nuclide: NuclidePreset::Eu152,
                seed: 0xDB00_0003,
            });
            (
                DigiBase::from(DigiBaseE::from_transport(transport)),
                "digiBASE-E (Debug)",
                "DEBUG:digiBASE-E",
                ReconnectPolicy::network_default(),
            )
        }
        DebugMockKind::DigiBaseUsb
        | DebugMockKind::DetectiveXHttp
        | DebugMockKind::DetectiveXUsb
        | DebugMockKind::DigiDart
        | DebugMockKind::DigiDartLf
        | DebugMockKind::DigiDartSerial
        | DebugMockKind::Identifinder400
        | DebugMockKind::MicroDetectiveUsb
        | DebugMockKind::Mock
        | DebugMockKind::Radiacode101
        | DebugMockKind::Radiacode102
        | DebugMockKind::Radiacode103
        | DebugMockKind::Radiacode103G
        | DebugMockKind::Radiacode110
        | DebugMockKind::RadiacodeZero
        | DebugMockKind::Raysid => {
            let transport = LiveDigiBaseUsbTransport::new(
                DigiBaseUsbVariant::Standard,
                "DEBUG-DB-USB",
                SamplerConfig {
                    calib: [0.0_f64, 2.0_f64, 0.0_f64],
                    channels: 1024,
                    fwhm_at_662_kev: 48.0_f64,
                    mean_cps: 160.0_f64,
                    nuclide: NuclidePreset::Co60,
                    seed: 0xDB00_0001,
                },
            );
            (
                DigiBase::from(DigiBaseUsb::from_transport(
                    transport,
                    DigiBaseUsbVariant::Standard,
                )),
                "digiBASE USB (Debug)",
                "DEBUG:digiBASE-USB",
                ReconnectPolicy::never(),
            )
        }
    };
    let driver = DigiBaseDriver::from_client(client, name, link_name, policy);
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

fn connect_digidart_mock(kind: DebugMockKind) -> ConnectedDriver {
    let (tk, model, conn, name, link_name, nuclide, seed) = match kind {
        DebugMockKind::DigiDartLf => (
            TransportKind::Usb,
            DigiDartModel::DigiDartLf,
            ConnectionType::Usb,
            "digiDART-LF (Debug)",
            "DEBUG:digiDART-LF",
            NuclidePreset::Na22,
            0xDD00_0002,
        ),
        DebugMockKind::DigiDartSerial => (
            TransportKind::Serial,
            DigiDartModel::DigiDart,
            ConnectionType::Serial,
            "digiDART Serial (Debug)",
            "DEBUG:digiDART-Serial",
            NuclidePreset::Am241Cs137,
            0xDD00_0003,
        ),
        DebugMockKind::DigiDart
        | DebugMockKind::DetectiveXHttp
        | DebugMockKind::DetectiveXUsb
        | DebugMockKind::DigiBaseEthernet
        | DebugMockKind::DigiBaseRh
        | DebugMockKind::DigiBaseUsb
        | DebugMockKind::Identifinder400
        | DebugMockKind::MicroDetectiveUsb
        | DebugMockKind::Mock
        | DebugMockKind::Radiacode101
        | DebugMockKind::Radiacode102
        | DebugMockKind::Radiacode103
        | DebugMockKind::Radiacode103G
        | DebugMockKind::Radiacode110
        | DebugMockKind::RadiacodeZero
        | DebugMockKind::Raysid => (
            TransportKind::Usb,
            DigiDartModel::DigiDart,
            ConnectionType::Usb,
            "digiDART (Debug)",
            "DEBUG:digiDART",
            NuclidePreset::Cs137K40,
            0xDD00_0001,
        ),
    };
    let transport: Box<dyn ::digidart::Transport> = Box::new(digidart::MockDigiDartTransport::new(
        tk, model, nuclide, seed,
    ));
    let client = DigiDart::from_transport(transport);
    let driver = DigiDartDriver::from_client(client, name, link_name, conn);
    let link = Arc::clone(driver.link());
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

fn connect_radiacode_mock(kind: DebugMockKind) -> ConnectedDriver {
    let (name, link_name, spec) = radiacode_mock_spec(kind);
    let link: Arc<dyn DeviceLink> = Arc::new(radiacode::MockRadiacodeLink::new(link_name, spec));
    let driver = RadiacodeDriver::new(Arc::clone(&link), name);
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

const fn radiacode_mock_spec(
    kind: DebugMockKind,
) -> (&'static str, &'static str, RadiacodeMockSpec) {
    match kind {
        DebugMockKind::Radiacode101 => (
            "RadiaCode-101 (Debug)",
            "DEBUG:RadiaCode-101",
            RadiacodeMockSpec {
                calib: [4.2_f32, 2.38_f32, 0.000_36_f32],
                dosimeter_only: false,
                fwhm_at_662_kev: 62.0_f64,
                nuclide: NuclidePreset::Cs137,
                seed: 0x0101_0001,
                serial: "RC-101-DEBUG",
            },
        ),
        DebugMockKind::Radiacode102 => (
            "RadiaCode-102 (Debug)",
            "DEBUG:RadiaCode-102",
            RadiacodeMockSpec {
                calib: [4.0_f32, 2.40_f32, 0.000_35_f32],
                dosimeter_only: false,
                fwhm_at_662_kev: 56.0_f64,
                nuclide: NuclidePreset::Co60,
                seed: 0x0102_0002,
                serial: "RC-102-DEBUG",
            },
        ),
        DebugMockKind::Radiacode103 => (
            "RadiaCode-103 (Debug)",
            "DEBUG:RadiaCode-103",
            RadiacodeMockSpec {
                calib: [5.0_f32, 2.42_f32, 0.000_34_f32],
                dosimeter_only: false,
                fwhm_at_662_kev: 52.0_f64,
                nuclide: NuclidePreset::Ba133,
                seed: 0x0103_0003,
                serial: "RC-103-DEBUG",
            },
        ),
        DebugMockKind::Radiacode110 => (
            "RadiaCode-110 (Debug)",
            "DEBUG:RadiaCode-110",
            RadiacodeMockSpec {
                calib: [3.5_f32, 2.44_f32, 0.000_32_f32],
                dosimeter_only: false,
                fwhm_at_662_kev: 54.0_f64,
                nuclide: NuclidePreset::Na22,
                seed: 0x0110_0005,
                serial: "RC-110-DEBUG",
            },
        ),
        DebugMockKind::RadiacodeZero => (
            "RadiaCode Zero#RC-410-DEBUG",
            "DEBUG:RadiaCode-Zero",
            RadiacodeMockSpec {
                calib: [0.0_f32, 0.0_f32, 0.0_f32],
                dosimeter_only: true,
                fwhm_at_662_kev: 55.0_f64,
                nuclide: NuclidePreset::Cs137,
                seed: 0x0410_0006,
                serial: "RC-410-DEBUG",
            },
        ),
        DebugMockKind::Radiacode103G
        | DebugMockKind::DetectiveXHttp
        | DebugMockKind::DetectiveXUsb
        | DebugMockKind::DigiBaseEthernet
        | DebugMockKind::DigiBaseRh
        | DebugMockKind::DigiBaseUsb
        | DebugMockKind::DigiDart
        | DebugMockKind::DigiDartLf
        | DebugMockKind::DigiDartSerial
        | DebugMockKind::Identifinder400
        | DebugMockKind::MicroDetectiveUsb
        | DebugMockKind::Mock
        | DebugMockKind::Raysid => (
            "RadiaCode-103G (Debug)",
            "DEBUG:RadiaCode-103G",
            RadiacodeMockSpec {
                calib: [23.4_f32, 2.45_f32, 0.000_35_f32],
                dosimeter_only: false,
                fwhm_at_662_kev: 44.0_f64,
                nuclide: NuclidePreset::Eu152,
                seed: 0x0103_6004,
                serial: "RC-103G-DEBUG",
            },
        ),
    }
}
