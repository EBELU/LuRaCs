use eframe::egui;

use crate::gui::events::{ConnectionCommand, NetworkDeviceKind};
use crate::gui::widgets::form_grid::form_grid;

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
        self.init_last_ip(last_ip);
        self.open = true;
    }

    pub(crate) fn init_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            self.address = last_ip.to_string();
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.address.trim().is_empty()
    }

    pub(crate) fn build_command(&self) -> Option<ConnectionCommand> {
        let trimmed = self.address.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(ConnectionCommand::Network {
                address: trimmed.to_string(),
                kind: self.kind,
                use_gps: self.use_gps,
            })
        }
    }

    pub(crate) fn render_body(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "network_connect_grid", 2, |ui| {
            ui.label("Device IP:");
            ui.add(
                egui::TextEdit::singleline(&mut self.address)
                    .desired_width(240.0)
                    .hint_text("192.168.1.100"),
            );
            ui.end_row();

            ui.label("Device Type:");
            luracs_ui_kit::CraftSelect::new("network_device_kind", self.kind.label()).show(
                ui,
                |ui| {
                    for kind in NetworkDeviceKind::ALL {
                        luracs_ui_kit::CraftSelect::option_value(
                            ui,
                            &mut self.kind,
                            kind,
                            kind.label(),
                        );
                    }
                },
            );
            ui.end_row();

            ui.label("");
            ui.checkbox(&mut self.use_gps, "Use for GPS");
            ui.end_row();
        });
    }

    pub(crate) fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel_clicked = ui.button("Cancel").clicked();
        let connect_clicked = ui
            .add_enabled(self.is_valid(), egui::Button::new("Connect"))
            .clicked();
        (cancel_clicked, connect_clicked)
    }
}
