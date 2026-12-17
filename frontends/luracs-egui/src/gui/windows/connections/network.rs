//! Network detector connection dialog for specifying host/IP, protocol kind,
//! and optional embedded GPS forwarding.

use eframe::egui;

use crate::gui::events::{ConnectionCommand, NetworkDeviceKind};
use crate::gui::widgets::form_grid::form_grid;

/// Dialog state for connecting to a network-attached radiation detector.
pub struct NetworkWindow {
    /// Target host name or IP address (e.g., `"192.168.1.100"`).
    pub address: String,
    /// Network detector protocol/model variant.
    pub kind: NetworkDeviceKind,
    /// Whether to use the detector's embedded GPS stream as the application GPS source.
    pub use_gps: bool,
}

impl NetworkWindow {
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

    pub(crate) fn init_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            self.address = last_ip.to_string();
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.address.trim().is_empty()
    }

    /// Creates a new network connection dialog defaulting to `DetectiveX`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            address: String::new(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: false,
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
            crate::gui::widgets::CraftSelect::new("network_device_kind", self.kind.label()).show(
                ui,
                |ui| {
                    for kind in NetworkDeviceKind::ALL {
                        crate::gui::widgets::CraftSelect::option_value(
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

impl Default for NetworkWindow {
    fn default() -> Self {
        Self::new()
    }
}
