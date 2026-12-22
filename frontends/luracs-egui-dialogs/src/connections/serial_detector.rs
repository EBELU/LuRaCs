//! RS-232 serial detector connection dialog with OS port enumeration,
//! device family selection, and baud-rate configuration.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::events::{ConnectionCommand, SerialDeviceKind};
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::form_grid::form_grid;

use super::serial_gps::SerialPortEntry;

/// Standard RS-232 baud rates supported for serial radiation detectors.
const BAUD_RATES: [u32; 6] = [9600, 19_200, 38_400, 57_600, 115_200, 230_400];

/// Dialog state for connecting to an RS-232 serial radiation detector.
#[derive(Debug)]
pub struct SerialDetectorWindow {
    /// Serial baud rate in bits/s (defaults to `38400` for ORTEC `digiDART`).
    pub baud_rate: u32,
    error_message: Option<String>,
    /// Selected serial detector protocol/model family.
    pub kind: SerialDeviceKind,
    /// Selected or manually entered serial device path (e.g., `"/dev/ttyUSB0"` or `"COM3"`).
    pub port: String,
    pub(super) ports: Vec<SerialPortEntry>,
}

impl SerialDetectorWindow {
    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn build_command(&self) -> Option<ConnectionCommand> {
        let trimmed = self.port.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(ConnectionCommand::Serial {
                port: trimmed.to_owned(),
                baud_rate: self.baud_rate,
                kind: self.kind,
            })
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub const fn is_ports_empty(&self) -> bool {
        self.ports.is_empty()
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.port.trim().is_empty()
    }

    /// Creates a new serial detector dialog defaulting to `digiDART` at `38400` baud.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            port: String::new(),
            baud_rate: SerialDeviceKind::DigiDart.default_baud_rate(),
            kind: SerialDeviceKind::DigiDart,
            ports: Vec::new(),
            error_message: None,
        }
    }

    /// Queries the OS for currently attached serial ports and updates the port list.
    pub fn refresh_ports(&mut self) {
        self.error_message = None;
        match luracs_clients::serial_scan::try_scan_serial_ports() {
            Ok(list) => {
                self.ports = list
                    .into_iter()
                    .map(|port| SerialPortEntry {
                        port_name: port.port_name,
                        description: port.description,
                    })
                    .collect();
            }
            Err(err) => {
                self.ports.clear();
                self.error_message = Some(format!("Failed to list serial ports: {err}"));
            }
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let metrics = UiMetrics::from_ui(ui);
        let prev_kind = self.kind;

        form_grid(ui, "serial_detector_grid", 2, |ui| {
            ui.label("Device Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "serial_detector_kind",
                &mut self.kind,
                SerialDeviceKind::ALL
                    .iter()
                    .map(|&kind| (kind, kind.label())),
            )
            .a11y_label("Device Type")
            .show(ui);
            ui.end_row();

            ui.label("Port:");
            ui.allocate_ui(egui::vec2(260.0_f32, ui.spacing().interact_size.y), |ui| {
                TextField::new("Port", Bind::bound(&mut self.port))
                    .placeholder("/dev/ttyUSB0 or COM3")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
            ui.end_row();

            ui.label("Baud Rate:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "serial_detector_baud",
                &mut self.baud_rate,
                BAUD_RATES.iter().map(|&baud| (baud, baud.to_string())),
            )
            .a11y_label("Baud Rate")
            .show(ui);
            ui.end_row();
        });

        if self.kind != prev_kind {
            self.baud_rate = self.kind.default_baud_rate();
        }

        ui.add_space(metrics.gap.y);
        ui.label("Detected Ports:");

        if self.ports.is_empty() {
            ui.weak("No serial ports detected.");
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
                    body_request = Some(ConnectionCommand::Serial {
                        port: entry.port_name.clone(),
                        baud_rate: self.baud_rate,
                        kind: self.kind,
                    });
                    body_close = true;
                }
            }
        }
        (body_request, body_close)
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_footer_left(&self, ui: &mut egui::Ui) -> bool {
        Button::new("Rescan")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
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

impl Default for SerialDetectorWindow {
    fn default() -> Self {
        Self::new()
    }
}
