//! Network detector connection dialog for specifying host/IP, protocol kind,
//! and optional embedded GPS forwarding.

use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::events::{ConnectionCommand, NetworkDeviceKind};
use luracs_egui_kit::widgets::form_grid::form_grid;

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
    /// Internal workbench helper exposed across frontend crates.
    pub fn build_command(&self) -> Option<ConnectionCommand> {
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn init_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            self.address = last_ip.to_string();
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn is_valid(&self) -> bool {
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "network_connect_grid", 2, |ui| {
            ui.label("Device IP:");
            ui.allocate_ui(egui::vec2(240.0, ui.spacing().interact_size.y), |ui| {
                TextField::new("Device IP", Bind::bound(&mut self.address))
                    .placeholder("192.168.1.100")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
            ui.end_row();

            ui.label("Device Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "network_device_kind",
                &mut self.kind,
                NetworkDeviceKind::ALL.iter().map(|&k| (k, k.label())),
            )
            .a11y_label("Device Type")
            .show(ui);
            ui.end_row();

            ui.label("");
            Checkbox::new(Bind::bound(&mut self.use_gps))
                .label("Use for GPS")
                .show(ui);
            ui.end_row();
        });
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel_clicked = Button::new("Cancel")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked();
        let connect_clicked = Button::new("Connect")
            .variant(Variant::PRIMARY)
            .enabled(self.is_valid())
            .show(ui)
            .clicked();
        (cancel_clicked, connect_clicked)
    }
}

impl Default for NetworkWindow {
    fn default() -> Self {
        Self::new()
    }
}
