//! Serial NMEA GPS connection dialog with OS port enumeration and baud-rate
//! selection.

use eframe::egui;

use crate::gui::events::ConnectionCommand;
use crate::gui::layout::UiMetrics;
use crate::gui::widgets::form_grid::form_grid;

const BAUD_RATES: [u32; 8] = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200];

/// Dialog state for connecting to a serial NMEA GPS receiver.
pub struct SerialGpsWindow {
    /// Selected or manually entered serial device path (e.g., `"/dev/ttyUSB0"` or `"COM3"`).
    pub port: String,
    /// Serial baud rate in bits/s (defaults to `4800`, standard NMEA 0183).
    pub baud_rate: u32,
    pub(super) ports: Vec<SerialPortEntry>,
    error_message: Option<String>,
}

/// Enumerated operating-system serial port entry.
#[derive(Debug, Clone)]
pub struct SerialPortEntry {
    /// OS device path or port identifier (e.g., `"/dev/ttyUSB0"`).
    pub port_name: String,
    /// Human-readable transport or USB product description.
    pub description: String,
}

impl SerialGpsWindow {
    pub(crate) fn build_command(&self) -> Option<ConnectionCommand> {
        let trimmed = self.port.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(ConnectionCommand::SerialGps {
                port: trimmed.to_string(),
                baud_rate: self.baud_rate,
            })
        }
    }

    pub(crate) fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub(crate) const fn is_ports_empty(&self) -> bool {
        self.ports.is_empty()
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.port.trim().is_empty()
    }

    /// Creates a new serial GPS dialog defaulting to 4800 baud.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            port: String::new(),
            baud_rate: 4800,
            ports: Vec::new(),
            error_message: None,
        }
    }

    /// Queries the OS for currently attached serial ports and updates the port list.
    pub fn refresh_ports(&mut self) {
        self.error_message = None;
        match serialport::available_ports() {
            Ok(list) => {
                self.ports = list
                    .into_iter()
                    .map(|p| {
                        let desc = match p.port_type {
                            serialport::SerialPortType::UsbPort(info) => {
                                info.product.unwrap_or_else(|| {
                                    format!("USB {:04x}:{:04x}", info.vid, info.pid)
                                })
                            }
                            serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
                            serialport::SerialPortType::PciPort => "PCI".into(),
                            serialport::SerialPortType::Unknown => "Serial".into(),
                        };
                        SerialPortEntry {
                            port_name: p.port_name,
                            description: desc,
                        }
                    })
                    .collect();
            }
            Err(e) => {
                self.ports.clear();
                self.error_message = Some(format!("Failed to list serial ports: {e}"));
            }
        }
    }

    pub(crate) fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let metrics = UiMetrics::from_ui(ui);
        form_grid(ui, "serial_gps_grid", 2, |ui| {
            ui.label("Port:");
            ui.add(
                egui::TextEdit::singleline(&mut self.port)
                    .desired_width(260.0)
                    .hint_text("/dev/ttyUSB0 or COM3"),
            );
            ui.end_row();

            ui.label("Baud Rate:");
            crate::gui::widgets::CraftSelect::new("serial_gps_baud", self.baud_rate.to_string()).show(
                ui,
                |ui| {
                    for baud in BAUD_RATES {
                        let label = baud.to_string();
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut self.baud_rate,
                            baud,
                            &label,
                        );
                    }
                },
            );
            ui.end_row();
        });

        ui.add_space(metrics.gap.y);
        ui.label("Detected Ports:");

        if self.ports.is_empty() {
            ui.label("No serial ports detected.");
        } else {
            for entry in &self.ports {
                let label = format!("{} ({})", entry.port_name, entry.description);
                let resp = ui.selectable_label(self.port == entry.port_name, label);
                if resp.clicked() {
                    self.port = entry.port_name.clone();
                }
                if resp.double_clicked() {
                    self.port = entry.port_name.clone();
                    body_request = Some(ConnectionCommand::SerialGps {
                        port: entry.port_name.clone(),
                        baud_rate: self.baud_rate,
                    });
                    body_close = true;
                }
            }
        }
        (body_request, body_close)
    }

    pub(crate) fn render_footer_left(
        &self,
        ui: &mut egui::Ui,
        gps_connected: bool,
    ) -> (bool, bool, bool) {
        let rescan = ui.button("Rescan").clicked();
        let mock_gps = ui.button("Mock GPS").clicked();
        let disconnect = ui
            .add_enabled(gps_connected, egui::Button::new("Disconnect"))
            .clicked();
        (rescan, mock_gps, disconnect)
    }

    pub(crate) fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel = ui.button("Cancel").clicked();
        let connect = ui
            .add_enabled(self.is_valid(), egui::Button::new("Connect"))
            .clicked();
        (cancel, connect)
    }
}

impl Default for SerialGpsWindow {
    fn default() -> Self {
        Self::new()
    }
}
