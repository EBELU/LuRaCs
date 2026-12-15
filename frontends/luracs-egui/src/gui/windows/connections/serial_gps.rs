use eframe::egui;

use crate::gui::chrome::{StatusMessage, ViewportShell, WindowPolicy};
use crate::gui::events::ConnectionCommand;
use crate::gui::layout::UiMetrics;
use crate::gui::widgets::form_grid::form_grid;

// ---------------------------------------------------------------------------
// Serial GPS Connection Window
// ---------------------------------------------------------------------------

const BAUD_RATES: [u32; 8] = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200];

#[derive(Debug, Clone)]
pub struct SerialPortEntry {
    pub port_name: String,
    pub description: String,
}

pub struct SerialGpsWindow {
    pub open: bool,
    pub port: String,
    pub baud_rate: u32,
    pub(super) ports: Vec<SerialPortEntry>,
    error_message: Option<String>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for SerialGpsWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialGpsWindow {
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

    pub fn open_and_scan(&mut self) {
        self.open = true;
        self.refresh_ports();
    }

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

    pub(crate) fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub(crate) const fn is_ports_empty(&self) -> bool {
        self.ports.is_empty()
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.port.trim().is_empty()
    }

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
            luracs_ui_kit::CraftSelect::new("serial_gps_baud", self.baud_rate.to_string()).show(
                ui,
                |ui| {
                    for baud in BAUD_RATES {
                        let label = baud.to_string();
                        luracs_ui_kit::CraftSelect::option_value(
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

        let valid = self.is_valid();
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
                let (req, close) = self.render_body(ui);
                body_request = req;
                body_close = close;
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
        } else if connect_clicked && let Some(cmd) = self.build_command() {
            request = Some(cmd);
            close_requested = true;
        }
        (request, close_requested)
    }
}
