//! Centralized operating-system serial port enumeration.

/// Metadata for a discovered operating-system serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortInfo {
    /// OS device path or port identifier (e.g., `"/dev/ttyUSB0"` or `"COM3"`).
    pub port_name: String,
    /// Human-readable transport or USB product description.
    pub description: String,
    /// USB Vendor ID if this port is backed by a USB-to-serial bridge.
    pub usb_vid: Option<u16>,
    /// USB Product ID if this port is backed by a USB-to-serial bridge.
    pub usb_pid: Option<u16>,
    /// USB serial number string, if reported by the OS.
    pub usb_serial: Option<String>,
    /// USB manufacturer string, if reported by the OS.
    pub usb_manufacturer: Option<String>,
}

#[cfg(not(target_os = "android"))]
fn from_tokio_port(port: tokio_serial::SerialPortInfo) -> SerialPortInfo {
    match port.port_type {
        tokio_serial::SerialPortType::UsbPort(info) => {
            let description = info
                .product
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("USB {:04x}:{:04x}", info.vid, info.pid));
            SerialPortInfo {
                port_name: port.port_name,
                description,
                usb_vid: Some(info.vid),
                usb_pid: Some(info.pid),
                usb_serial: info.serial_number,
                usb_manufacturer: info.manufacturer,
            }
        }
        tokio_serial::SerialPortType::BluetoothPort => SerialPortInfo {
            port_name: port.port_name,
            description: "Bluetooth".into(),
            usb_vid: None,
            usb_pid: None,
            usb_serial: None,
            usb_manufacturer: None,
        },
        tokio_serial::SerialPortType::PciPort => SerialPortInfo {
            port_name: port.port_name,
            description: "PCI".into(),
            usb_vid: None,
            usb_pid: None,
            usb_serial: None,
            usb_manufacturer: None,
        },
        tokio_serial::SerialPortType::Unknown => SerialPortInfo {
            port_name: port.port_name,
            description: "Serial".into(),
            usb_vid: None,
            usb_pid: None,
            usb_serial: None,
            usb_manufacturer: None,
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
            .map_err(|e| format!("serial port enumeration failed: {e}"))?;
        let out: Vec<SerialPortInfo> = ports.into_iter().map(from_tokio_port).collect();
        tracing::debug!(count = out.len(), "Enumerated serial ports");
        Ok(out)
    }

    #[cfg(target_os = "android")]
    {
        Ok(Vec::new())
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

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
}
