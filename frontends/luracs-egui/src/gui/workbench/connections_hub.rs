//! Unified 6-tab Connections Hub overlay (USB, BLE, Network, Serial, Serial GPS, Drivers).

use std::path::Path;
use std::time::Duration;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Entry, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Segmented as CraftSegmented, SegmentedLayout};
use craft_ui_widgets::display::Divider;
use eframe::egui;
use tokio::runtime::Handle;

use crate::gui::chrome::{StatusMessage, render_footer_bar, render_status_strip};
use crate::gui::events::ConnectionCommand;
use crate::gui::widgets::{IconButton, IconId};
use crate::gui::{
    BluetoothWindow, DriverLibraryDialog, NetworkWindow, SerialDetectorWindow, SerialGpsWindow,
    UsbWindow,
};
use crate::theme_egui::tokens_from_ctx;

const BACKDROP_ALPHA: u8 = 120;
const HUB_BODY_HEIGHT: f32 = 300.0;

const HUB_MAX_WIDTH: f32 = 620.0;

/// Active tab inside [`ConnectionsHubState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionTab {
    /// USB detector discovery and connection tab.
    #[default]
    Usb,
    /// Bluetooth Low Energy detector scan and connection tab.
    Ble,
    /// TCP/network detector connection tab.
    Network,
    /// RS-232 serial detector discovery and connection tab.
    Serial,
    /// Serial port GPS discovery and connection tab.
    SerialGps,
    /// Third-party hardware driver library management tab.
    Drivers,
}

/// Borrowed state required to render [`ConnectionsHubState::show`].
pub struct ConnectionsHubContext<'a> {
    /// USB scanner and selection state.
    pub usb: &'a mut UsbWindow,
    /// BLE scanner and selection state.
    pub ble: &'a mut BluetoothWindow,
    /// Network IP/port connection form state.
    pub network: &'a mut NetworkWindow,
    /// RS-232 serial detector port list and connection form state.
    pub serial_detector: &'a mut SerialDetectorWindow,
    /// Serial GPS port list and connection form state.
    pub serial_gps: &'a mut SerialGpsWindow,
    /// Third-party driver library list and delete confirmation state.
    pub drivers: &'a mut DriverLibraryDialog,
    /// Tokio runtime handle used to spawn asynchronous USB/BLE scans.
    pub runtime_handle: &'a Handle,
    /// Directory containing installed third-party driver libraries.
    pub drivers_dir: &'a Path,
    /// Whether a GPS source is currently connected.
    pub gps_connected: bool,
    /// Currently connected detector `(name, address)` pairs used for scan filtering and disconnect.
    pub connected_devices: &'a [(String, luracs_clients::DeviceAddress)],
    /// Recently connected BLE detector names offered as one-click retry buttons.
    pub recent_ble: &'a [String],
    /// Last-used network detector IP address for pre-filling the Network tab.
    pub last_network_ip: &'a str,
    /// `true` when a foreground root modal is open above the hub and owns input.
    pub blocked_by_modal: bool,
}

/// Actions emitted by [`ConnectionsHubState::show`] during a frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionsHubOutcome {
    /// Connection or disconnection command to execute, if any.
    pub connection: Option<ConnectionCommand>,
    /// Connected detector name to disconnect, if clicked.
    pub disconnect_device: Option<String>,
    /// Recent Bluetooth device name to retry connecting to, if clicked.
    pub retry_bluetooth: Option<String>,
    /// `true` when the user clicked `Import Drivers`.
    pub import_drivers: bool,
}

/// Runtime state for the unified 6-tab Connections Hub modal/overlay.
#[derive(Debug, Default)]
pub struct ConnectionsHubState {
    open: bool,
    active_tab: ConnectionTab,
}

impl ConnectionTab {
    /// Ordered list of all 6 Connections Hub tabs.
    pub const ALL: [Self; 6] = [
        Self::Usb,
        Self::Ble,
        Self::Network,
        Self::Serial,
        Self::SerialGps,
        Self::Drivers,
    ];

    /// Returns the vector icon representing this tab.
    #[must_use]
    pub const fn icon(self) -> IconId {
        match self {
            Self::Usb => IconId::Usb,
            Self::Ble => IconId::Bluetooth,
            Self::Network => IconId::Network,
            Self::Serial => IconId::Console,
            Self::SerialGps => IconId::Gps,
            Self::Drivers => IconId::Cpu,
        }
    }

    /// Returns the human-readable tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Ble => "BLE",
            Self::Network => "Network",
            Self::Serial => "Serial",
            Self::SerialGps => "Serial GPS",
            Self::Drivers => "Drivers",
        }
    }
}

impl std::fmt::Debug for ConnectionsHubContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionsHubContext")
            .field("drivers_dir", &self.drivers_dir)
            .field("gps_connected", &self.gps_connected)
            .field("connected_devices_len", &self.connected_devices.len())
            .field("recent_ble_len", &self.recent_ble.len())
            .finish_non_exhaustive()
    }
}

impl ConnectionsHubState {
    /// Returns the currently selected [`ConnectionTab`].
    #[must_use]
    pub const fn active_tab(&self) -> ConnectionTab {
        self.active_tab
    }

    /// Closes the Connections Hub overlay.
    pub const fn close(&mut self) {
        self.open = false;
    }

    /// Returns `true` while the Connections Hub overlay is open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Creates a closed [`ConnectionsHubState`] defaulting to [`ConnectionTab::Usb`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            active_tab: ConnectionTab::Usb,
        }
    }

    /// Opens the Connections Hub overlay directly on `tab`.
    pub const fn open_tab(&mut self, tab: ConnectionTab) {
        self.active_tab = tab;
        self.open = true;
    }

    /// Renders the unified Connections Hub overlay when open.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        ctx_data: ConnectionsHubContext<'_>,
    ) -> ConnectionsHubOutcome {
        let mut outcome = ConnectionsHubOutcome::default();
        if !self.open {
            return outcome;
        }

        // Always poll active scans while open and hide devices that are already connected.
        ctx_data.usb.poll_scan();
        ctx_data.ble.poll_scan();
        ctx_data.network.poll_scan();
        ctx_data.usb.prune_connected(ctx_data.connected_devices);
        ctx_data.ble.prune_connected(ctx_data.connected_devices);
        if ctx_data.ble.is_scanning() || ctx_data.network.is_scanning() {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        if self.active_tab == ConnectionTab::Drivers {
            ctx_data.drivers.ensure_loaded(ctx_data.drivers_dir);
        }

        let driver_modal_open =
            self.active_tab == ConnectionTab::Drivers && ctx_data.drivers.has_open_modal();
        let interaction_blocked = driver_modal_open || ctx_data.blocked_by_modal;

        // INVARIANT: Escape closes the hub only when neither the Drivers
        // delete-confirmation modal nor a foreground ROOT `ModalShell` is open
        // above it, so nested modals always dismiss one layer at a time.
        if !interaction_blocked && crate::gui::chrome::consume_escape(ui.ctx()) {
            ctx_data.ble.cancel_scan();
            ctx_data.drivers.clear_pending_delete();
            self.close();
            return outcome;
        }

        let ctx_owned = ui.ctx().clone();
        let ctx = &ctx_owned;
        let viewport_rect = ctx.input(egui::InputState::viewport_rect);
        let mut close_requested = false;
        let mut switched_tab: Option<ConnectionTab> = None;

        // 1. Dimmed backdrop (click outside closes hub unless a modal is open above it).
        let mut backdrop_interacted = false;
        let backdrop_resp = egui::Area::new(egui::Id::unique("connections_hub_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(viewport_rect.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(viewport_rect.size(), egui::Sense::click_and_drag());
                backdrop_interacted =
                    resp.clicked() || resp.drag_started() || resp.is_pointer_button_down_on();
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_black_alpha(BACKDROP_ALPHA),
                );
                if !interaction_blocked && resp.clicked() {
                    close_requested = true;
                }
            });
        backdrop_interacted |= backdrop_resp.response.clicked()
            || backdrop_resp.response.drag_started()
            || backdrop_resp.response.is_pointer_button_down_on();

        // 2. Centered Connections Hub card.
        let card_width = (viewport_rect.width() - 48.0).clamp(320.0, HUB_MAX_WIDTH);
        let mut usb_rescan = false;
        let mut ble_rescan = false;
        let mut network_lan_scan = false;
        let mut serial_rescan = false;
        let mut gps_rescan = false;
        let mut driver_delete = false;

        let tokens = tokens_from_ctx(ctx);
        let floating_cr =
            egui::CornerRadius::same(tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8);

        let card_resp = egui::Area::new(egui::Id::unique("connections_hub_card"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .interactable(true)
            .show(ctx, |ui| {
                let frame = egui::Frame::NONE
                    .fill(tokens.colors.surface.panel)
                    .stroke(egui::Stroke::new(
                        tokens.shape.stroke_width,
                        tokens.colors.line.border,
                    ))
                    .corner_radius(floating_cr)
                    .inner_margin(egui::Margin::same(14));
                frame.show(ui, |ui| {
                    ui.set_width(card_width - 28.0);
                    ui.add_enabled_ui(!interaction_blocked, |ui| {
                        // Header row + Close button
                        ui.horizontal(|ui| {
                            ui.heading("Connections");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if IconButton::new(IconId::Close)
                                        .size(24.0)
                                        .tooltip("Close (Esc)")
                                        .show(ui)
                                        .clicked()
                                    {
                                        close_requested = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);

                        // 6-tab Craft segmented tab bar
                        let tab_entries: [Entry<ConnectionTab>; 6] =
                            ConnectionTab::ALL.map(|tab| Entry::new(tab, tab.label()));
                        let mut current_tab = self.active_tab;
                        let _tab_out = ui
                            .add_enabled_ui(!interaction_blocked, |ui| {
                                CraftSegmented::new(
                                    "Connections",
                                    Bind::bound(&mut current_tab),
                                    &tab_entries,
                                )
                                .layout(SegmentedLayout::Wrap)
                                .show(ui)
                            })
                            .inner;
                        if current_tab != self.active_tab {
                            switched_tab = Some(current_tab);
                        }
                        ui.add_space(6.0);

                        // Active tab body
                        let body_height =
                            (viewport_rect.height() - 220.0).clamp(160.0, HUB_BODY_HEIGHT);
                        egui::ScrollArea::vertical()
                            .id_salt(("connections_hub_body_scroll", self.active_tab as u8))
                            .min_scrolled_height(body_height)
                            .max_height(body_height)
                            .auto_shrink([false, false])
                            .show(ui, |ui| match self.active_tab {
                                ConnectionTab::Usb => {
                                    let (req, close) = ctx_data.usb.render_body(ui);
                                    if req.is_some() {
                                        outcome.connection = req;
                                    }
                                    close_requested |= close;
                                    if let Some(dev) = render_connected_devices_section(
                                        ui,
                                        ctx_data.connected_devices,
                                    ) {
                                        outcome.disconnect_device = Some(dev);
                                    }
                                }
                                ConnectionTab::Ble => {
                                    let (req, close) = ctx_data.ble.render_body(ui);
                                    if req.is_some() {
                                        outcome.connection = req;
                                    }
                                    close_requested |= close;

                                    let available_recent: Vec<&String> = ctx_data
                                        .recent_ble
                                        .iter()
                                        .filter(|name| {
                                            !ctx_data.connected_devices.iter().any(|(n, addr)| {
                                                n.eq_ignore_ascii_case(name)
                                                    || matches!(
                                                        addr,
                                                        luracs_clients::DeviceAddress::Ble {
                                                            name: ble_name,
                                                            ..
                                                        } if ble_name.eq_ignore_ascii_case(name)
                                                    )
                                            })
                                        })
                                        .collect();
                                    if !available_recent.is_empty() {
                                        ui.add_space(8.0);
                                        Divider::horizontal().show(ui);
                                        ui.label(
                                            egui::RichText::new("Recent BLE Connections")
                                                .small()
                                                .weak(),
                                        );
                                        ui.horizontal_wrapped(|ui| {
                                            for name in available_recent {
                                                if Button::new(name.clone())
                                                    .variant(Variant::SECONDARY)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    outcome.retry_bluetooth = Some(name.clone());
                                                    close_requested = true;
                                                }
                                            }
                                        });
                                    }
                                    if let Some(dev) = render_connected_devices_section(
                                        ui,
                                        ctx_data.connected_devices,
                                    ) {
                                        outcome.disconnect_device = Some(dev);
                                    }
                                }
                                ConnectionTab::Network => {
                                    let (req, close) = ctx_data.network.render_body(ui);
                                    if req.is_some() {
                                        outcome.connection = req;
                                    }
                                    close_requested |= close;
                                    if let Some(dev) = render_connected_devices_section(
                                        ui,
                                        ctx_data.connected_devices,
                                    ) {
                                        outcome.disconnect_device = Some(dev);
                                    }
                                }
                                ConnectionTab::Serial => {
                                    let (req, close) = ctx_data.serial_detector.render_body(ui);
                                    if req.is_some() {
                                        outcome.connection = req;
                                    }
                                    close_requested |= close;
                                    if let Some(dev) = render_connected_devices_section(
                                        ui,
                                        ctx_data.connected_devices,
                                    ) {
                                        outcome.disconnect_device = Some(dev);
                                    }
                                }
                                ConnectionTab::SerialGps => {
                                    let (req, close) = ctx_data.serial_gps.render_body(ui);
                                    if req.is_some() {
                                        outcome.connection = req;
                                    }
                                    close_requested |= close;
                                }
                                ConnectionTab::Drivers => {
                                    ctx_data.drivers.render_body_list(ui);
                                }
                            });

                        // Optional error status line
                        let status_error = match self.active_tab {
                            ConnectionTab::Usb => ctx_data.usb.error_message(),
                            ConnectionTab::Ble => ctx_data.ble.error_message(),
                            ConnectionTab::Network => ctx_data.network.error_message(),
                            ConnectionTab::Serial => ctx_data.serial_detector.error_message(),
                            ConnectionTab::SerialGps => ctx_data.serial_gps.error_message(),
                            ConnectionTab::Drivers => ctx_data.drivers.error_message(),
                        };
                        if let Some(err) = status_error {
                            ui.add_space(4.0);
                            render_status_strip(ui, StatusMessage::error(err));
                        }

                        ui.add_space(4.0);
                        Divider::horizontal().show(ui);
                        ui.add_space(4.0);

                        // Standardized two-sided footer bar per tab
                        match self.active_tab {
                            ConnectionTab::Usb => {
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        if ctx_data.usb.render_footer_left(ui) {
                                            usb_rescan = true;
                                        }
                                    },
                                    |ui| {
                                        let (cancel, connect) =
                                            ctx_data.usb.render_footer_right(ui);
                                        if cancel {
                                            close_requested = true;
                                        }
                                        if connect
                                            && let Some(cmd) = ctx_data.usb.selected_command()
                                        {
                                            outcome.connection = Some(cmd);
                                            close_requested = true;
                                        }
                                    },
                                );
                            }
                            ConnectionTab::Ble => {
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        if ctx_data.ble.render_footer_left(ui) {
                                            ble_rescan = true;
                                        }
                                    },
                                    |ui| {
                                        let (cancel, connect) =
                                            ctx_data.ble.render_footer_right(ui);
                                        if cancel {
                                            close_requested = true;
                                        }
                                        if connect
                                            && let Some(cmd) = ctx_data.ble.selected_command()
                                        {
                                            outcome.connection = Some(cmd);
                                            close_requested = true;
                                        }
                                    },
                                );
                            }
                            ConnectionTab::Network => {
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        if ctx_data.network.render_footer_left(ui) {
                                            network_lan_scan = true;
                                        }
                                    },
                                    |ui| {
                                        let (cancel, connect) =
                                            ctx_data.network.render_footer_right(ui);
                                        if cancel {
                                            close_requested = true;
                                        }
                                        if connect
                                            && let Some(cmd) = ctx_data.network.build_command()
                                        {
                                            outcome.connection = Some(cmd);
                                            close_requested = true;
                                        }
                                    },
                                );
                            }
                            ConnectionTab::Serial => {
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        if ctx_data.serial_detector.render_footer_left(ui) {
                                            serial_rescan = true;
                                        }
                                    },
                                    |ui| {
                                        let (cancel, connect) =
                                            ctx_data.serial_detector.render_footer_right(ui);
                                        if cancel {
                                            close_requested = true;
                                        }
                                        if connect
                                            && let Some(cmd) =
                                                ctx_data.serial_detector.build_command()
                                        {
                                            outcome.connection = Some(cmd);
                                            close_requested = true;
                                        }
                                    },
                                );
                            }
                            ConnectionTab::SerialGps => {
                                let mut mock_gps_clicked = false;
                                let mut disconnect_clicked = false;
                                let mut cancel_clicked = false;
                                let mut connect_clicked = false;
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        let (rescan, mock_gps, disconnect) = ctx_data
                                            .serial_gps
                                            .render_footer_left(ui, ctx_data.gps_connected);
                                        if rescan {
                                            gps_rescan = true;
                                        }
                                        mock_gps_clicked |= mock_gps;
                                        disconnect_clicked |= disconnect;
                                    },
                                    |ui| {
                                        let (cancel, connect) =
                                            ctx_data.serial_gps.render_footer_right(ui);
                                        cancel_clicked |= cancel;
                                        connect_clicked |= connect;
                                    },
                                );
                                if mock_gps_clicked {
                                    outcome.connection = Some(ConnectionCommand::MockGps);
                                    close_requested = true;
                                } else if disconnect_clicked {
                                    outcome.connection = Some(ConnectionCommand::DisconnectGps);
                                    close_requested = true;
                                } else if connect_clicked
                                    && let Some(cmd) = ctx_data.serial_gps.build_command()
                                {
                                    outcome.connection = Some(cmd);
                                    close_requested = true;
                                } else if cancel_clicked {
                                    close_requested = true;
                                }
                            }
                            ConnectionTab::Drivers => {
                                let can_delete = ctx_data.drivers.can_delete();
                                render_footer_bar(
                                    ui,
                                    |ui| {
                                        if Button::new("Import Drivers")
                                            .variant(Variant::PRIMARY)
                                            .show(ui)
                                            .clicked()
                                        {
                                            outcome.import_drivers = true;
                                        }
                                        if Button::new("Delete Selected")
                                            .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                                            .enabled(can_delete)
                                            .show(ui)
                                            .clicked()
                                        {
                                            driver_delete = true;
                                        }
                                    },
                                    |ui| {
                                        if Button::new("Close")
                                            .variant(Variant::SECONDARY)
                                            .show(ui)
                                            .clicked()
                                        {
                                            close_requested = true;
                                        }
                                    },
                                );
                            }
                        }
                    });
                });
            });

        // Keep the hub card above its backdrop in Order::Foreground even on drag/click.
        if backdrop_interacted || ctx.top_layer_id() == Some(backdrop_resp.response.layer_id) {
            ctx.move_to_top(card_resp.response.layer_id);
        }

        // 3. Render DriverLibraryDialog's destructive confirmation ModalShell above the hub
        //    (skipped while a foreground ROOT modal is open so ROOT retains Escape priority).
        if self.active_tab == ConnectionTab::Drivers && !ctx_data.blocked_by_modal {
            ctx_data
                .drivers
                .render_confirm_modal(ui, ctx_data.drivers_dir);
        }

        if let Some(next_tab) = switched_tab {
            self.active_tab = next_tab;
            match next_tab {
                ConnectionTab::Usb => {
                    if !ctx_data.usb.is_scanning() && ctx_data.usb.is_empty() {
                        ctx_data.usb.start_scan(ctx_data.runtime_handle, ctx);
                    }
                }
                ConnectionTab::Ble => {
                    if !ctx_data.ble.is_scanning() && ctx_data.ble.is_empty() {
                        ctx_data.ble.start_scan(ctx_data.runtime_handle, ctx);
                    }
                }
                ConnectionTab::Network => {
                    ctx_data.network.init_last_ip(ctx_data.last_network_ip);
                }
                ConnectionTab::Serial => {
                    if ctx_data.serial_detector.is_ports_empty() {
                        ctx_data.serial_detector.refresh_ports();
                    }
                }
                ConnectionTab::SerialGps => {
                    if ctx_data.serial_gps.is_ports_empty() {
                        ctx_data.serial_gps.refresh_ports();
                    }
                }
                ConnectionTab::Drivers => {
                    ctx_data.drivers.ensure_loaded(ctx_data.drivers_dir);
                }
            }
        }

        if usb_rescan {
            ctx_data.usb.start_scan(ctx_data.runtime_handle, ctx);
        }
        if ble_rescan {
            ctx_data.ble.start_scan(ctx_data.runtime_handle, ctx);
        }
        if network_lan_scan {
            ctx_data
                .network
                .start_lan_scan(ctx_data.runtime_handle, ctx);
        }
        if serial_rescan {
            ctx_data.serial_detector.refresh_ports();
        }
        if gps_rescan {
            ctx_data.serial_gps.refresh_ports();
        }
        if driver_delete {
            ctx_data.drivers.request_delete_selected();
        }

        if close_requested {
            ctx_data.ble.cancel_scan();
            ctx_data.drivers.clear_pending_delete();
            self.close();
        }

        outcome
    }

    /// Toggles the Connections Hub overlay between open and closed states.
    pub const fn toggle(&mut self) {
        self.open = !self.open;
    }
}

fn render_connected_devices_section(
    ui: &mut egui::Ui,
    connected_devices: &[(String, luracs_clients::DeviceAddress)],
) -> Option<String> {
    if connected_devices.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = connected_devices.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();

    let mut disconnect_target = None;
    ui.add_space(8.0);
    Divider::horizontal().show(ui);
    ui.label(egui::RichText::new("Connected Devices").small().weak());
    for name in names {
        ui.horizontal(|ui| {
            ui.label(name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Button::new("Disconnect")
                    .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                    .show(ui)
                    .clicked()
                {
                    disconnect_target = Some(name.to_owned());
                }
            });
        });
    }
    disconnect_target
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn connections_hub_craft_tabs_render_cleanly_at_800x600_font_24() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let dir = std::env::temp_dir().join(format!(
            "luracs_connections_hub_24pt_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        struct State {
            hub: ConnectionsHubState,
            usb: UsbWindow,
            ble: BluetoothWindow,
            net: NetworkWindow,
            serial_detector: SerialDetectorWindow,
            gps: SerialGpsWindow,
            drivers: DriverLibraryDialog,
            handle: tokio::runtime::Handle,
            drivers_dir: PathBuf,
        }

        let mut hub = ConnectionsHubState::new();
        hub.open_tab(ConnectionTab::Usb);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tokens = crate::theme_egui::resolve_tokens(
                        crate::theme_egui::Scheme::Flat,
                        crate::theme_egui::Brightness::MediumDark,
                    );
                    crate::theme_egui::apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                    st.hub.show(
                        ui,
                        ConnectionsHubContext {
                            usb: &mut st.usb,
                            ble: &mut st.ble,
                            network: &mut st.net,
                            serial_detector: &mut st.serial_detector,
                            serial_gps: &mut st.gps,
                            drivers: &mut st.drivers,
                            runtime_handle: &st.handle,
                            drivers_dir: &st.drivers_dir,
                            gps_connected: false,
                            connected_devices: &[],
                            recent_ble: &[],
                            last_network_ip: "",
                            blocked_by_modal: false,
                        },
                    );
                },
                State {
                    hub,
                    usb: UsbWindow::new(),
                    ble: BluetoothWindow::new(),
                    net: NetworkWindow::new(),
                    serial_detector: SerialDetectorWindow::new(),
                    gps: SerialGpsWindow::new(),
                    drivers: DriverLibraryDialog::new(),
                    handle: rt.handle().clone(),
                    drivers_dir: dir.clone(),
                },
            );

        harness.run();
        assert!(harness.state().hub.is_open());
        assert!(harness.query_by_label("USB").is_some());
        assert!(harness.query_by_label("BLE").is_some());
        harness.get_by_label("BLE").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::Ble);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn connections_hub_renders_all_five_tabs_and_preserves_controls() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let dir = std::env::temp_dir().join(format!(
            "luracs_connections_hub_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(dir.join("test_driver.so"), b"drv").expect("write dummy driver");

        struct State {
            hub: ConnectionsHubState,
            usb: UsbWindow,
            ble: BluetoothWindow,
            net: NetworkWindow,
            serial_detector: SerialDetectorWindow,
            gps: SerialGpsWindow,
            drivers: DriverLibraryDialog,
            handle: tokio::runtime::Handle,
            drivers_dir: PathBuf,
            recent_ble: Vec<String>,
            outcomes: Vec<ConnectionsHubOutcome>,
        }

        let mut hub = ConnectionsHubState::new();
        hub.open_tab(ConnectionTab::Usb);

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(960.0, 680.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let outcome = st.hub.show(
                        ui,
                        ConnectionsHubContext {
                            usb: &mut st.usb,
                            ble: &mut st.ble,
                            network: &mut st.net,
                            serial_detector: &mut st.serial_detector,
                            serial_gps: &mut st.gps,
                            drivers: &mut st.drivers,
                            runtime_handle: &st.handle,
                            drivers_dir: &st.drivers_dir,
                            gps_connected: true,
                            connected_devices: &[],
                            recent_ble: &st.recent_ble,
                            last_network_ip: "192.168.1.50",
                            blocked_by_modal: false,
                        },
                    );
                    if outcome.connection.is_some()
                        || outcome.retry_bluetooth.is_some()
                        || outcome.import_drivers
                    {
                        st.outcomes.push(outcome);
                    }
                },
                State {
                    hub,
                    usb: UsbWindow::new(),
                    ble: BluetoothWindow::new(),
                    net: NetworkWindow::new(),
                    serial_detector: SerialDetectorWindow::new(),
                    gps: SerialGpsWindow::new(),
                    drivers: DriverLibraryDialog::new(),
                    handle: rt.handle().clone(),
                    drivers_dir: dir.clone(),
                    recent_ble: vec!["RadiaCode-102".to_owned()],
                    outcomes: Vec::new(),
                },
            );

        // 1. USB tab
        harness.run();
        assert!(harness.query_by_label("Rescan").is_some());
        assert!(harness.query_by_label("Connect").is_some());

        // 2. BLE tab (with 5s scan + recent retry)
        harness.get_by_label("BLE").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::Ble);
        assert!(harness.query_by_label("RadiaCode-102").is_some());
        assert!(harness.query_by_label("Rescan").is_some());

        // 3. Network tab (with Use for GPS)
        harness.get_by_label("Network").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::Network);
        assert!(harness.query_by_label("Use for GPS").is_some());

        // 4. Serial detector tab (RS-232 digiDART)
        harness.get_by_label("Serial").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::Serial);
        assert!(harness.query_by_label("Rescan").is_some());
        assert!(harness.query_by_label("Connect").is_some());

        // 5. Serial GPS tab (with Mock GPS + Disconnect)
        harness.get_by_label("Serial GPS").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::SerialGps);
        assert!(harness.query_by_label("Mock GPS").is_some());
        assert!(harness.query_by_label("Disconnect").is_some());

        // 5. Drivers tab (with Import Drivers + Delete Selected confirm modal)
        harness.get_by_label("Drivers").click();
        harness.run();
        assert_eq!(harness.state().hub.active_tab(), ConnectionTab::Drivers);
        assert!(harness.query_by_label("Import Drivers").is_some());
        assert!(harness.query_by_label("Delete Selected").is_some());

        harness.get_by_label("test_driver.so").click();
        harness.run();
        harness.get_by_label("Delete Selected").click();
        harness.run();
        assert!(harness.state().drivers.has_open_modal());

        // Escape closes ONLY the delete confirm modal, keeping the hub open!
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().drivers.has_open_modal());
        assert!(harness.state().hub.is_open());

        // Second Escape closes the hub.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(!harness.state().hub.is_open());

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn connections_hub_lists_connected_devices_for_disconnect_and_hides_them_from_recent_ble() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let dir = std::env::temp_dir().join(format!(
            "luracs_connections_hub_disconnect_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        struct State {
            hub: ConnectionsHubState,
            usb: UsbWindow,
            ble: BluetoothWindow,
            net: NetworkWindow,
            serial_detector: SerialDetectorWindow,
            gps: SerialGpsWindow,
            drivers: DriverLibraryDialog,
            handle: tokio::runtime::Handle,
            drivers_dir: PathBuf,
            connected: Vec<(String, luracs_clients::DeviceAddress)>,
            recent_ble: Vec<String>,
            disconnected: Vec<String>,
        }

        let mut hub = ConnectionsHubState::new();
        hub.open_tab(ConnectionTab::Ble);

        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(960.0, 680.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let outcome = st.hub.show(
                        ui,
                        ConnectionsHubContext {
                            usb: &mut st.usb,
                            ble: &mut st.ble,
                            network: &mut st.net,
                            serial_detector: &mut st.serial_detector,
                            serial_gps: &mut st.gps,
                            drivers: &mut st.drivers,
                            runtime_handle: &st.handle,
                            drivers_dir: &st.drivers_dir,
                            gps_connected: false,
                            connected_devices: &st.connected,
                            recent_ble: &st.recent_ble,
                            last_network_ip: "",
                            blocked_by_modal: false,
                        },
                    );
                    if let Some(dev) = outcome.disconnect_device {
                        st.disconnected.push(dev);
                    }
                },
                State {
                    hub,
                    usb: UsbWindow::new(),
                    ble: BluetoothWindow::new(),
                    net: NetworkWindow::new(),
                    serial_detector: SerialDetectorWindow::new(),
                    gps: SerialGpsWindow::new(),
                    drivers: DriverLibraryDialog::new(),
                    handle: rt.handle().clone(),
                    drivers_dir: dir.clone(),
                    connected: vec![(
                        "RadiaCode-103".to_owned(),
                        luracs_clients::DeviceAddress::Ble {
                            name: "RadiaCode-103".to_owned(),
                            address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
                        },
                    )],
                    recent_ble: vec!["RadiaCode-103".to_owned(), "RaySID-999".to_owned()],
                    disconnected: Vec::new(),
                },
            );

        harness.run();
        // Connected device must appear under Connected Devices with a Disconnect button,
        // while still-disconnected recent BLE device remains clickable.
        assert!(harness.query_by_label("Connected Devices").is_some());
        assert!(harness.query_by_label("RaySID-999").is_some());
        harness.get_by_label("Disconnect").click();
        harness.run();
        assert_eq!(harness.state().disconnected, vec!["RadiaCode-103".to_owned()]);

        drop(std::fs::remove_dir_all(&dir));
    }
}
