//! Serial GPS receiver discovery and connection window.

use eframe::egui;

use crate::gui::chrome::{StatusMessage, ViewportShell, WindowPolicy};
use crate::gui::events::ConnectionCommand;
use crate::gui::layout::UiMetrics;
use crate::gui::widgets::form_grid::form_grid;

const BAUD_RATES: [u32; 8] = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200];

/// Discovered host serial port entry displayed in [`SerialGpsWindow`].
#[derive(Debug, Clone)]
pub struct SerialPortEntry {
    /// OS device path or port name (e.g. `/dev/ttyUSB0` or `COM3`).
    pub port_name: String,
    /// Human-readable adapter description (USB product, Bluetooth, PCI, or Serial).
    pub description: String,
}

/// Floating viewport for selecting a serial port and baud rate to connect a GPS receiver.
pub struct SerialGpsWindow {
    /// Whether the serial GPS viewport is currently open.
    pub open: bool,
    /// Selected or manually entered serial port path.
    pub port: String,
    /// Configured serial baud rate in bits per second (default `4800`).
    pub baud_rate: u32,
    pub(super) ports: Vec<SerialPortEntry>,
    error_message: Option<String>,
    /// Outbox of GUI actions emitted when connecting or disconnecting GPS.
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for SerialGpsWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialGpsWindow {
    /// Creates a closed [`SerialGpsWindow`] defaulting to 4800 baud.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            port: String::new(),
            baud_rate: 4800,
            ports: Vec::new(),
            error_message: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Opens the viewport and refreshes the list of available OS serial ports.
    pub fn open_and_scan(&mut self) {
        self.open = true;
        self.refresh_ports();
    }

    /// Re-enumerates host serial ports via `serialport::available_ports`.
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

    /// Renders the serial GPS connection viewport; no-ops when [`Self::open`] is `false`.
    pub fn render(&mut self, ui: &egui::Ui, gps_connected: bool) {
        if !self.open {
            return;
        }

        let (request, close_requested) = self.render_viewport(ui, gps_connected);

        if close_requested {
            self.open = false;
        }
        if let Some(req) = request {
            self.gui_actions
                .push(crate::gui::GuiAction::Connection(req));
        }
    }

    pub(super) fn render_viewport(
        &mut self,
        ui: &egui::Ui,
        gps_connected: bool,
    ) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let mut rescan_requested = false;
        let mut mock_gps_clicked = false;
        let mut disconnect_clicked = false;
        let mut cancel_clicked = false;
        let mut connect_clicked = false;

        let valid = !self.port.trim().is_empty();
        let error_text = self.error_message.clone();
        let outcome = ViewportShell::new(
            "connection_window_serial_gps",
            "Connect USB Serial GPS",
            WindowPolicy::Fixed {
                base_size: [480.0, 340.0],
            },
        )
        .status(error_text.as_deref().map(StatusMessage::error))
        .show(
            ui,
            |ui| {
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
                    egui::ComboBox::from_id_salt("serial_gps_baud")
                        .selected_text(self.baud_rate.to_string())
                        .show_ui(ui, |ui| {
                            for baud in BAUD_RATES {
                                ui.selectable_value(&mut self.baud_rate, baud, baud.to_string());
                            }
                        });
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
            },
            |ui| {
                if ui.button("Rescan").clicked() {
                    rescan_requested = true;
                }
                if ui.button("Mock GPS").clicked() {
                    mock_gps_clicked = true;
                }
                if ui
                    .add_enabled(gps_connected, egui::Button::new("Disconnect"))
                    .clicked()
                {
                    disconnect_clicked = true;
                }
            },
            |ui| {
                if ui.button("Cancel").clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .add_enabled(valid, egui::Button::new("Connect"))
                    .clicked()
                {
                    connect_clicked = true;
                }
            },
        );

        if rescan_requested {
            self.refresh_ports();
        }
        let mut request = body_request;
        let mut close_requested = body_close || cancel_clicked || outcome.close_requested;
        if mock_gps_clicked {
            request = Some(ConnectionCommand::MockGps);
            close_requested = true;
        } else if disconnect_clicked {
            request = Some(ConnectionCommand::DisconnectGps);
            close_requested = true;
        } else if connect_clicked && !self.port.trim().is_empty() {
            request = Some(ConnectionCommand::SerialGps {
                port: self.port.trim().to_string(),
                baud_rate: self.baud_rate,
            });
            close_requested = true;
        }
        (request, close_requested)
    }
}
