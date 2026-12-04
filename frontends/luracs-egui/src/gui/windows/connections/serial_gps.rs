use eframe::egui;

use crate::gui::events::ConnectionCommand;

use super::show_connection_viewport;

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

        let (request, close_requested) = show_connection_viewport(
            ui,
            "connection_window_serial_gps",
            "Connect USB Serial GPS",
            [440.0, 320.0],
            false,
            |ui| self.render_contents(ui, gps_connected),
        );

        if close_requested {
            self.open = false;
        }
        if let Some(req) = request {
            self.gui_actions
                .push(crate::gui::GuiAction::Connection(req));
        }
    }

    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        gps_connected: bool,
    ) -> (Option<ConnectionCommand>, bool) {
        let mut request = None;
        let mut close_requested = false;

        egui::Grid::new("serial_gps_grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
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

        ui.add_space(6.0);
        ui.label("Detected Ports:");

        if let Some(err) = &self.error_message {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 40.0)
            .show(ui, |ui| {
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
                            request = Some(ConnectionCommand::SerialGps {
                                port: entry.port_name.clone(),
                                baud_rate: self.baud_rate,
                            });
                            close_requested = true;
                        }
                    }
                }
            });

        ui.separator();

        ui.horizontal(|ui| {
            if ui.button("Rescan").clicked() {
                self.refresh_ports();
            }
            if ui.button("Mock GPS").clicked() {
                request = Some(ConnectionCommand::MockGps);
                close_requested = true;
            }
            if ui
                .add_enabled(gps_connected, egui::Button::new("Disconnect"))
                .clicked()
            {
                request = Some(ConnectionCommand::DisconnectGps);
                close_requested = true;
            }
            if ui.button("Cancel").clicked() {
                close_requested = true;
            }
            let valid = !self.port.trim().is_empty();
            if ui
                .add_enabled(valid, egui::Button::new("Connect"))
                .clicked()
            {
                request = Some(ConnectionCommand::SerialGps {
                    port: self.port.trim().to_string(),
                    baud_rate: self.baud_rate,
                });
                close_requested = true;
            }
        });

        (request, close_requested)
    }
}

