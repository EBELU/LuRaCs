use luracs_clients::{ConnectionType, DeviceAddress, DeviceKind};
use luracs_core::AppCommand;

use super::ScriptOutput;
use super::cli::{
    CliNetworkDeviceKind, CliSerialDeviceKind, CliUsbDeviceKind, ConnectTarget, DeviceCmd,
    ScanTarget,
};

pub(super) fn handle_device(action: DeviceCmd, out: &mut ScriptOutput) {
    match action {
        DeviceCmd::Scan { target } => handle_device_scan(&target, out),
        DeviceCmd::Connect { target } => handle_device_connect(target, out),
        DeviceCmd::Disconnect {
            name,
            remove_spectrum,
        } => {
            out.commands.push(AppCommand::DisconnectDevice {
                name: name.clone(),
                remove_spectrum,
            });
            out.line(format!("Disconnecting '{name}'…"));
        }
    }
}

fn handle_device_connect(target: ConnectTarget, out: &mut ScriptOutput) {
    match target {
        ConnectTarget::Mock => {
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::Other("None".into()),
                kind: DeviceKind::Mock,
                connection: ConnectionType::Ble,
                use_gps: false,
            });
            out.line("Connecting mock device…");
        }
        ConnectTarget::Network {
            addr,
            kind,
            use_gps,
        } => {
            let (device_kind, default_port, effective_gps) = match kind {
                CliNetworkDeviceKind::DetectiveX => (DeviceKind::DetectiveX, 80, use_gps),
                CliNetworkDeviceKind::Identifinder => (DeviceKind::Identifinder400, 80, false),
                CliNetworkDeviceKind::DigiBaseE => (
                    DeviceKind::DigiBase,
                    luracs_clients::devices::digibase::DEFAULT_ETHERNET_PORT,
                    false,
                ),
            };
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::from_network_str_with_default_port(&addr, default_port),
                kind: device_kind,
                connection: ConnectionType::Network,
                use_gps: effective_gps,
            });
            out.line(format!("Connecting network device at {addr}…"));
        }
        ConnectTarget::Usb {
            kind,
            vid,
            pid,
            serial,
            use_gps,
        } => {
            if let Some((device_kind, vendor_id, product_id, resolved_serial)) =
                resolve_usb_target(kind, vid, pid, serial)
            {
                let effective_gps = use_gps && device_kind == DeviceKind::DetectiveX;
                out.commands.push(AppCommand::ConnectDevice {
                    address: DeviceAddress::Usb {
                        vendor_id,
                        product_id,
                        serial: resolved_serial,
                    },
                    kind: device_kind.clone(),
                    connection: ConnectionType::Usb,
                    use_gps: effective_gps,
                });
                out.line(format!(
                    "Connecting USB {device_kind} ({vendor_id:04x}:{product_id:04x})…"
                ));
            } else {
                out.line(
                    "No supported USB detector found. Specify a kind (e.g. `device connect usb detective_x`) or `--vid` and `--pid`.",
                );
            }
        }
        ConnectTarget::Serial { baud, kind, port } => {
            let device_kind = match kind {
                CliSerialDeviceKind::DigiDart => DeviceKind::DigiDart,
            };
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::Serial {
                    port: port.clone(),
                    baud_rate: baud,
                },
                kind: device_kind,
                connection: ConnectionType::Serial,
                use_gps: false,
            });
            out.line(format!("Connecting serial detector on {port} @ {baud}…"));
        }
    }
}

fn handle_device_scan(target: &ScanTarget, out: &mut ScriptOutput) {
    match target {
        ScanTarget::Usb => {
            let found = luracs_clients::scan_usb_devices();
            if found.is_empty() {
                out.line("(no USB devices found)");
            } else {
                for dev in found {
                    out.line(format!(
                        "{:04x}:{:04x} {} (bus {}, addr {})",
                        dev.vendor_id, dev.product_id, dev.product, dev.bus_id, dev.device_address
                    ));
                }
            }
        }
        ScanTarget::Serial => match luracs_clients::serial_scan::try_scan_serial_ports() {
            Ok(ports) if ports.is_empty() => out.line("(no serial ports found)"),
            Ok(ports) => {
                for port in ports {
                    out.line(format!("{} ({})", port.port_name, port.description));
                }
            }
            Err(err) => out.line(format!("Serial scan failed: {err}")),
        },
    }
}

fn resolve_usb_target(
    kind: CliUsbDeviceKind,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<String>,
) -> Option<(DeviceKind, u16, u16, Option<String>)> {
    match kind {
        CliUsbDeviceKind::Auto => {
            if let (Some(vendor_id), Some(product_id)) = (vid, pid) {
                luracs_clients::usb_scan::identify_usb_device(vendor_id, product_id, "")
                    .map(|dev_kind| (dev_kind, vendor_id, product_id, serial))
            } else {
                select_auto_usb_device(
                    luracs_clients::scan_usb_devices(),
                    vid,
                    pid,
                    serial.as_deref(),
                )
                .map(|(dev_kind, vendor_id, product_id, matched_serial)| {
                    (dev_kind, vendor_id, product_id, matched_serial.or(serial))
                })
            }
        }
        CliUsbDeviceKind::Radiacode => Some((
            DeviceKind::Radiacode,
            vid.unwrap_or(luracs_clients::devices::radiacode::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::radiacode::PRODUCT_ID),
            serial,
        )),
        CliUsbDeviceKind::DigiBase => Some((
            DeviceKind::DigiBase,
            vid.unwrap_or(luracs_clients::devices::digibase::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::digibase::PRODUCT_ID_STD),
            serial,
        )),
        CliUsbDeviceKind::DigiBaseRh => Some((
            DeviceKind::DigiBase,
            vid.unwrap_or(luracs_clients::devices::digibase::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::digibase::PRODUCT_ID_RH),
            serial,
        )),
        CliUsbDeviceKind::DigiDart => Some((
            DeviceKind::DigiDart,
            vid.unwrap_or(luracs_clients::devices::digidart::VENDOR_ID),
            pid.unwrap_or(0),
            serial,
        )),
        CliUsbDeviceKind::DetectiveX => Some((
            DeviceKind::DetectiveX,
            vid.unwrap_or(luracs_clients::devices::detective_x::VENDOR_ID),
            pid.unwrap_or(0),
            serial,
        )),
    }
}

pub(super) fn select_auto_usb_device(
    devices: impl IntoIterator<Item = luracs_clients::usb_scan::UsbDeviceInfo>,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<&str>,
) -> Option<(DeviceKind, u16, u16, Option<String>)> {
    let serial_filter = serial.map(str::trim).filter(|val| !val.is_empty());
    devices.into_iter().find_map(|dev| {
        let kind = dev.detected_kind?;
        if vid.is_some_and(|expected_vid| dev.vendor_id != expected_vid) {
            return None;
        }
        if pid.is_some_and(|expected_pid| dev.product_id != expected_pid) {
            return None;
        }
        if let Some(expected) = serial_filter {
            let actual = dev.serial.as_deref()?;
            if !actual.eq_ignore_ascii_case(expected) {
                return None;
            }
        }
        Some((kind, dev.vendor_id, dev.product_id, dev.serial))
    })
}
