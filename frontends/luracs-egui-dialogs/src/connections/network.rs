//! Network detector connection dialog for specifying host/IP, protocol kind,
//! optional embedded GPS forwarding, and LAN UDP discovery for ORTEC `digiBase-E`.

use std::sync::mpsc;
use std::time::Duration;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use tokio::runtime::Handle;

use luracs_egui_kit::events::{ConnectionCommand, NetworkDeviceKind};
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::form_grid::form_grid;

/// Duration of an asynchronous LAN UDP discovery probe for `digiBase-E` units.
const LAN_SCAN_TIMEOUT: Duration = Duration::from_secs(2);

/// Ethernet `digiBase-E` unit discovered via LAN UDP broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNetworkDevice {
    /// Formatted `ip:port` (or `[ipv6]:port`) target address.
    pub address: String,
    /// Colon-separated lowercase IEEE MAC address.
    pub mac: String,
    /// Advertised device name from the discovery packet (e.g. `"DIGIBASEE"`).
    pub name: String,
}

/// Dialog state for connecting to a network-attached radiation detector.
#[derive(Debug)]
pub struct NetworkWindow {
    /// Target host name or IP address (e.g., `"192.168.1.100"`).
    pub address: String,
    pub(super) discovered: Vec<DiscoveredNetworkDevice>,
    pub(super) error_message: Option<String>,
    /// Network detector protocol/model variant.
    pub kind: NetworkDeviceKind,
    pub(super) rx: Option<mpsc::Receiver<Result<Vec<DiscoveredNetworkDevice>, String>>>,
    pub(super) scanning: bool,
    selected_discovered_idx: Option<usize>,
    /// Whether to use the detector's embedded GPS stream as the application GPS source.
    pub use_gps: bool,
}

impl NetworkWindow {
    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn build_command(&self) -> Option<ConnectionCommand> {
        let trimmed = self.address.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(ConnectionCommand::Network {
                address: trimmed.to_owned(),
                kind: self.kind,
                use_gps: self.use_gps && self.kind.supports_gps(),
            })
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn init_last_ip(&mut self, last_ip: &str) {
        if self.address.is_empty() && !last_ip.is_empty() {
            last_ip.clone_into(&mut self.address);
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub const fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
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
            scanning: false,
            rx: None,
            discovered: Vec::new(),
            selected_discovered_idx: None,
            error_message: None,
        }
    }

    /// Polls any in-flight LAN discovery task and updates the discovered unit list.
    pub fn poll_scan(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(res) = rx.try_recv()
        {
            self.scanning = false;
            self.rx = None;
            match res {
                Ok(devs) => {
                    self.discovered = devs;
                    self.selected_discovered_idx = None;
                }
                Err(err) => {
                    self.error_message = Some(err);
                }
            }
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let metrics = UiMetrics::from_ui(ui);
        let placeholder = match self.kind {
            NetworkDeviceKind::DigiBaseE => "192.168.1.100:41598",
            NetworkDeviceKind::DetectiveX | NetworkDeviceKind::Identifinder400 => "192.168.1.100",
        };

        form_grid(ui, "network_connect_grid", 2, |ui| {
            ui.label("Device IP:");
            ui.allocate_ui(egui::vec2(240.0_f32, ui.spacing().interact_size.y), |ui| {
                TextField::new("Device IP", Bind::bound(&mut self.address))
                    .placeholder(placeholder)
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
            ui.end_row();

            ui.label("Device Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "network_device_kind",
                &mut self.kind,
                NetworkDeviceKind::ALL
                    .iter()
                    .map(|&kind| (kind, kind.label())),
            )
            .a11y_label("Device Type")
            .show(ui);
            ui.end_row();

            if self.kind.supports_gps() {
                ui.label("");
                Checkbox::new(Bind::bound(&mut self.use_gps))
                    .label("Use for GPS")
                    .show(ui);
                ui.end_row();
            } else {
                self.use_gps = false;
            }
        });

        if self.kind == NetworkDeviceKind::DigiBaseE {
            ui.add_space(metrics.gap.y);
            Divider::horizontal().show(ui);
            ui.label("Discovered digiBase-E Units:");
            (body_request, body_close) = self.render_discovered_units(ui);
        }

        (body_request, body_close)
    }

    fn render_discovered_units(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        if self.scanning {
            ui.label("Scanning LAN for digiBase-E units...");
            return (None, false);
        }
        if self.discovered.is_empty() {
            ui.weak("No digiBase-E units found. Click Scan LAN to search.");
            return (None, false);
        }

        let mut body_request = None;
        let mut body_close = false;
        for (idx, dev) in self.discovered.iter().enumerate() {
            let display_name = if dev.name.trim().is_empty() {
                "digiBase-E"
            } else {
                dev.name.as_str()
            };
            let label = format!("☢ {display_name} ({}, {})", dev.address, dev.mac);
            let resp = Button::new(label)
                .variant(if self.selected_discovered_idx == Some(idx) {
                    Variant::look(Emphasis::Soft, Tone::Accent)
                } else {
                    Variant::GHOST
                })
                .show(ui);
            if resp.clicked() {
                self.selected_discovered_idx = Some(idx);
                dev.address.clone_into(&mut self.address);
            }
            if resp.double_clicked() {
                self.selected_discovered_idx = Some(idx);
                dev.address.clone_into(&mut self.address);
                body_request = self.build_command();
                body_close = body_request.is_some();
            }
        }
        (body_request, body_close)
    }

    /// Renders the optional left-side footer action (`Scan LAN` when `digiBase-E` is selected).
    pub fn render_footer_left(&self, ui: &mut egui::Ui) -> bool {
        if self.kind != NetworkDeviceKind::DigiBaseE {
            return false;
        }
        Button::new("Scan LAN")
            .variant(Variant::SECONDARY)
            .enabled(!self.scanning)
            .show(ui)
            .clicked()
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

    /// Spawns a background LAN UDP discovery probe for `digiBase-E` units.
    pub fn start_lan_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.discovered.clear();
        self.selected_discovered_idx = None;
        self.error_message = None;
        self.scanning = true;

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let ctx_clone = ctx.clone();

        handle.spawn(async move {
            let res = scan_digibase_e_lan().await;
            drop(tx.send(res));
            ctx_clone.request_repaint();
        });
    }
}

impl Default for NetworkWindow {
    fn default() -> Self {
        Self::new()
    }
}

async fn scan_digibase_e_lan() -> Result<Vec<DiscoveredNetworkDevice>, String> {
    let found = luracs_clients::devices::digibase::discover_ethernet(LAN_SCAN_TIMEOUT)
        .await
        .map_err(|err| format!("LAN discovery failed: {err}"))?;

    let mut out: Vec<DiscoveredNetworkDevice> = found
        .into_iter()
        .map(|dev| {
            let ip = dev.addr.to_string();
            let address = if dev.addr.is_ipv6() {
                format!("[{ip}]:{}", dev.tcp_port)
            } else {
                format!("{ip}:{}", dev.tcp_port)
            };
            let mac = dev.mac_string();
            DiscoveredNetworkDevice {
                address,
                name: dev.name,
                mac,
            }
        })
        .collect();
    out.sort_by(|lhs, rhs| {
        lhs.address
            .cmp(&rhs.address)
            .then_with(|| lhs.mac.cmp(&rhs.mac))
    });
    Ok(out)
}
