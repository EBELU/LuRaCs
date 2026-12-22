//! Centralized operating-system serial port enumeration.

/// Metadata for a discovered operating-system serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortInfo {
    /// Human-readable transport or USB product description.
    pub description: String,
    /// OS device path or port identifier (e.g., `"/dev/ttyUSB0"` or `"COM3"`).
    pub port_name: String,
    /// USB manufacturer string, if reported by the OS.
    pub usb_manufacturer: Option<String>,
    /// USB Product ID if this port is backed by a USB-to-serial bridge.
    pub usb_pid: Option<u16>,
    /// USB serial number string, if reported by the OS.
    pub usb_serial: Option<String>,
    /// USB Vendor ID if this port is backed by a USB-to-serial bridge.
    pub usb_vid: Option<u16>,
}

#[cfg(not(target_os = "android"))]
fn from_tokio_port(port: tokio_serial::SerialPortInfo) -> SerialPortInfo {
    match port.port_type {
        tokio_serial::SerialPortType::UsbPort(info) => {
            let description = info
                .product
                .filter(|prod| !prod.trim().is_empty())
                .unwrap_or_else(|| format!("USB {:04x}:{:04x}", info.vid, info.pid));
            SerialPortInfo {
                description,
                port_name: port.port_name,
                usb_manufacturer: info.manufacturer,
                usb_pid: Some(info.pid),
                usb_serial: info.serial_number,
                usb_vid: Some(info.vid),
            }
        }
        tokio_serial::SerialPortType::BluetoothPort => SerialPortInfo {
            description: "Bluetooth".into(),
            port_name: port.port_name,
            usb_manufacturer: None,
            usb_pid: None,
            usb_serial: None,
            usb_vid: None,
        },
        tokio_serial::SerialPortType::PciPort => SerialPortInfo {
            description: "PCI".into(),
            port_name: port.port_name,
            usb_manufacturer: None,
            usb_pid: None,
            usb_serial: None,
            usb_vid: None,
        },
        tokio_serial::SerialPortType::Unknown => SerialPortInfo {
            description: "Serial".into(),
            port_name: port.port_name,
            usb_manufacturer: None,
            usb_pid: None,
            usb_serial: None,
            usb_vid: None,
        },
    }
}

/// Enumerates available OS serial ports synchronously, returning an empty list on error.
#[must_use]
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn scan_serial_ports() -> Vec<SerialPortInfo> {
    match try_scan_serial_ports() {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to enumerate serial ports");
            Vec::new()
        }
    }
}

/// Enumerates available OS serial ports synchronously.
///
/// # Errors
///
/// Returns an error string if the OS serial port query fails. Always returns
/// `Ok(Vec::new())` on Android where host TTY enumeration is unavailable.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn try_scan_serial_ports() -> Result<Vec<SerialPortInfo>, String> {
    #[cfg(not(target_os = "android"))]
    {
        let ports = tokio_serial::available_ports()
            .map_err(|err| format!("serial port enumeration failed: {err}"))?;
        let out: Vec<SerialPortInfo> = ports.into_iter().map(from_tokio_port).collect();
        tracing::debug!(count = out.len(), "Enumerated serial ports");
        Ok(out)
    }

    #[cfg(target_os = "android")]
    {
        tracing::debug!("Serial port enumeration is unavailable on Android");
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "android"))]
    #[test]
    fn maps_tokio_serial_port_types_cleanly() {
        let usb_named = from_tokio_port(tokio_serial::SerialPortInfo {
            port_name: "/dev/ttyUSB0".into(),
            port_type: tokio_serial::SerialPortType::UsbPort(tokio_serial::UsbPortInfo {
                vid: 0x0403,
                pid: 0x6001,
                serial_number: Some("FT12345".into()),
                manufacturer: Some("FTDI".into()),
                product: Some("FT232R USB UART".into()),
            }),
        });
        assert_eq!(usb_named.port_name, "/dev/ttyUSB0");
        assert_eq!(usb_named.description, "FT232R USB UART");
        assert_eq!(usb_named.usb_vid, Some(0x0403));
        assert_eq!(usb_named.usb_pid, Some(0x6001));
        assert_eq!(usb_named.usb_serial.as_deref(), Some("FT12345"));
        assert_eq!(usb_named.usb_manufacturer.as_deref(), Some("FTDI"));

        let usb_unnamed = from_tokio_port(tokio_serial::SerialPortInfo {
            port_name: "COM3".into(),
            port_type: tokio_serial::SerialPortType::UsbPort(tokio_serial::UsbPortInfo {
                vid: 0x1546,
                pid: 0x01A7,
                serial_number: None,
                manufacturer: None,
                product: Some("   ".into()),
            }),
        });
        assert_eq!(usb_unnamed.description, "USB 1546:01a7");

        let bt = from_tokio_port(tokio_serial::SerialPortInfo {
            port_name: "/dev/rfcomm0".into(),
            port_type: tokio_serial::SerialPortType::BluetoothPort,
        });
        assert_eq!(bt.description, "Bluetooth");
        assert_eq!(bt.usb_vid, None);

        let pci = from_tokio_port(tokio_serial::SerialPortInfo {
            port_name: "/dev/ttyS0".into(),
            port_type: tokio_serial::SerialPortType::PciPort,
        });
        assert_eq!(pci.description, "PCI");

        let unknown = from_tokio_port(tokio_serial::SerialPortInfo {
            port_name: "/dev/ttyACM0".into(),
            port_type: tokio_serial::SerialPortType::Unknown,
        });
        assert_eq!(unknown.description, "Serial");
    }

    #[test]
    fn scan_serial_ports_matches_try_scan() {
        let scanned = scan_serial_ports();
        if let Ok(ports) = try_scan_serial_ports() {
            assert_eq!(scanned.len(), ports.len());
        } else {
            assert_eq!(scanned, []);
        }
    }
}
