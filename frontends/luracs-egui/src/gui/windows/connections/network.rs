//! Network detector connection window (e.g. Detective-X and identiFINDER R400).

use eframe::egui;

use crate::gui::chrome::{ViewportShell, WindowPolicy};
use crate::gui::events::{ConnectionCommand, NetworkDeviceKind};
use crate::gui::widgets::form_grid::form_grid;

/// Floating viewport for entering a network detector IP/URL and device model.
pub struct NetworkWindow {
    /// Whether the network connection viewport is currently open.
    pub open: bool,
    /// Target host IP address or endpoint URL.
    pub address: String,
    /// Selected network detector protocol/model.
    pub kind: NetworkDeviceKind,
    /// Whether to also consume GPS coordinates exposed by the network detector.
    pub use_gps: bool,
    /// Outbox of GUI actions emitted when initiating a network connection.
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for NetworkWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkWindow {
    /// Creates a closed [`NetworkWindow`] defaulting to [`NetworkDeviceKind::DetectiveX`].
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

    /// Opens the viewport, pre-filling [`Self::address`] with `last_ip` if currently empty.
    pub fn open_with_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            self.address = last_ip.to_string();
        }
        self.open = true;
    }

    /// Renders the network connection viewport; no-ops when [`Self::open`] is `false`.
    pub fn render(&mut self, ui: &egui::Ui) {
        if !self.open {
            return;
        }

        let (request, close_requested) = self.render_viewport(ui);

        if close_requested {
            self.open = false;
        }
        if let Some(req) = request {
            self.gui_actions
                .push(crate::gui::GuiAction::Connection(req));
        }
    }

    pub(super) fn render_viewport(&mut self, ui: &egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut cancel_clicked = false;
        let mut connect_clicked = false;
        let valid = !self.address.trim().is_empty();

        let outcome = ViewportShell::new(
            "connection_window_network",
            "Connect Network Device",
            WindowPolicy::Fixed {
                base_size: [380.0, 185.0],
            },
        )
        .show(
            ui,
            |ui| {
                form_grid(ui, "network_connect_grid", 2, |ui| {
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
            },
            |_| {},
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

        if connect_clicked && !self.address.trim().is_empty() {
            (
                Some(ConnectionCommand::Network {
                    address: self.address.trim().to_string(),
                    kind: self.kind,
                    use_gps: self.use_gps,
                }),
                true,
            )
        } else {
            (None, cancel_clicked || outcome.close_requested)
        }
    }
}
