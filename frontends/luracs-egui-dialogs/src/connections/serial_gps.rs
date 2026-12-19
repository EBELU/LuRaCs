//! Serial NMEA GPS connection dialog with OS port enumeration and baud-rate
//! selection.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::events::ConnectionCommand;
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::form_grid::form_grid;

/// Supported serial baud rates (`0` = automatic baud-rate detection).
const BAUD_RATES: [u32; 9] = [0, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115_200];

/// Dialog state for connecting to a serial NMEA GPS receiver.
pub struct SerialGpsWindow {
    /// Selected or manually entered serial device path (e.g., `"/dev/ttyUSB0"` or `"COM3"`).
    pub port: String,
    /// Serial baud rate in bits/s (`0` = Auto-detect across standard GNSS baud rates).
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
    /// Internal workbench helper exposed across frontend crates.
    pub fn build_command(&self) -> Option<ConnectionCommand> {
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub const fn is_ports_empty(&self) -> bool {
        self.ports.is_empty()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn is_valid(&self) -> bool {
        !self.port.trim().is_empty()
    }

    /// Creates a new serial GPS dialog defaulting to automatic baud-rate detection (`0`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            port: String::new(),
            baud_rate: 0,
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let metrics = UiMetrics::from_ui(ui);
        form_grid(ui, "serial_gps_grid", 2, |ui| {
            ui.label("Port:");
            ui.allocate_ui(egui::vec2(260.0, ui.spacing().interact_size.y), |ui| {
                TextField::new("Port", Bind::bound(&mut self.port))
                    .placeholder("/dev/ttyUSB0 or COM3")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
            ui.end_row();

            ui.label("Baud Rate:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "serial_gps_baud",
                &mut self.baud_rate,
                BAUD_RATES.iter().map(|&b| {
                    let label = if b == 0 {
                        "Auto".to_owned()
                    } else {
                        b.to_string()
                    };
                    (b, label)
                }),
            )
            .a11y_label("Baud Rate")
            .show(ui);
            ui.end_row();
        });

        ui.add_space(metrics.gap.y);
        ui.label("Detected Ports:");

        if self.ports.is_empty() {
            ui.label("No serial ports detected.");
        } else {
            for entry in &self.ports {
                let label = format!("{} ({})", entry.port_name, entry.description);
                let resp = Button::new(label)
                    .variant(if self.port == entry.port_name {
                        Variant::look(Emphasis::Soft, Tone::Accent)
                    } else {
                        Variant::GHOST
                    })
                    .show(ui);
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_left(
        &self,
        ui: &mut egui::Ui,
        gps_connected: bool,
    ) -> (bool, bool, bool) {
        let rescan = Button::new("Rescan")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked();
        let mock_gps = Button::new("Mock GPS")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked();
        let disconnect = Button::new("Disconnect")
            .variant(Variant::look(Emphasis::Soft, Tone::Bad))
            .enabled(gps_connected)
            .show(ui)
            .clicked();
        (rescan, mock_gps, disconnect)
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel = Button::new("Cancel")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked();
        let connect = Button::new("Connect")
            .variant(Variant::PRIMARY)
            .enabled(self.is_valid())
            .show(ui)
            .clicked();
        (cancel, connect)
    }
}

impl Default for SerialGpsWindow {
    fn default() -> Self {
        Self::new()
    }
}
