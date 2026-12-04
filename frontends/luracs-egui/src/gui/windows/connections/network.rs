use eframe::egui;

use crate::gui::events::{ConnectionCommand, NetworkDeviceKind};

use super::show_connection_viewport;

// ---------------------------------------------------------------------------
// Network Connection Window
// ---------------------------------------------------------------------------

pub struct NetworkWindow {
    pub open: bool,
    pub address: String,
    pub kind: NetworkDeviceKind,
    pub use_gps: bool,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for NetworkWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkWindow {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            address: String::new(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: false,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    pub fn open_with_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            self.address = last_ip.to_string();
        }
        self.open = true;
    }

    pub fn render(&mut self, ui: &egui::Ui) {
        if !self.open {
            return;
        }

        let (request, close_requested) = show_connection_viewport(
            ui,
            "connection_window_network",
            "Connect Network Device",
            [380.0, 190.0],
            false,
            |ui| self.render_contents(ui),
        );

        if close_requested {
            self.open = false;
        }
        if let Some(req) = request {
            self.gui_actions
                .push(crate::gui::GuiAction::Connection(req));
        }
    }

    pub fn render_contents(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut request = None;
        let mut close_requested = false;

        egui::Grid::new("network_connect_grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Device IP:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.address)
                        .desired_width(240.0)
                        .hint_text("192.168.1.100"),
                );
                ui.end_row();

                ui.label("Device Type:");
                egui::ComboBox::from_id_salt("network_device_kind")
                    .selected_text(self.kind.label())
                    .show_ui(ui, |ui| {
                        for kind in NetworkDeviceKind::ALL {
                            ui.selectable_value(&mut self.kind, kind, kind.label());
                        }
                    });
                ui.end_row();

                ui.label("");
                ui.checkbox(&mut self.use_gps, "Use for GPS");
                ui.end_row();
            });

        ui.add_space(12.0);
        ui.separator();

        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                close_requested = true;
            }
            let valid = !self.address.trim().is_empty();
            if ui
                .add_enabled(valid, egui::Button::new("Connect"))
                .clicked()
            {
                request = Some(ConnectionCommand::Network {
                    address: self.address.trim().to_string(),
                    kind: self.kind,
                    use_gps: self.use_gps,
                });
                close_requested = true;
            }
        });

        (request, close_requested)
    }
}

