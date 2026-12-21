//! USB device discovery and connection dialog.

use std::sync::mpsc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;
use tokio::runtime::Handle;

use luracs_egui_kit::events::{ConnectionCommand, UsbDeviceKind};

/// USB device discovered during a bus enumeration scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbScannedDevice {
    /// USB Vendor ID (VID).
    pub vendor_id: u16,
    /// USB Product ID (PID).
    pub product_id: u16,
    /// USB serial string, if readable by the OS.
    pub serial: Option<String>,
    /// Human-readable product name.
    pub product: String,
    /// Platform USB bus identifier.
    pub bus_id: String,
    /// Device address on the USB bus.
    pub device_address: u8,
    /// `true` for recognized radiation detectors sorted to the top of the list.
    pub is_priority: bool,
}

/// Dialog state for scanning and connecting to USB radiation detectors.
pub struct UsbWindow {
    pub(super) scanning: bool,
    pub(super) rx: Option<mpsc::Receiver<Result<Vec<UsbScannedDevice>, String>>>,
    pub(super) devices: Vec<UsbScannedDevice>,
    pub(super) selected_idx: Option<usize>,
    pub(super) selected_kind: UsbDeviceKind,
    pub(super) use_gps: bool,
    pub(super) error_message: Option<String>,
}

async fn scan_usb_devices() -> Result<Vec<UsbScannedDevice>, String> {
    let list = tokio::task::spawn_blocking(luracs_clients::usb_scan::try_scan_usb_devices)
        .await
        .map_err(|e| format!("USB scan task failed: {e}"))??;

    Ok(list
        .into_iter()
        .map(|dev| UsbScannedDevice {
            vendor_id: dev.vendor_id,
            product_id: dev.product_id,
            serial: dev.serial,
            product: dev.product,
            bus_id: dev.bus_id,
            device_address: dev.device_address,
            is_priority: dev.is_priority,
        })
        .collect())
}

/// Returns `true` if `dev` matches any currently connected detector address.
#[must_use]
pub fn is_usb_device_connected(
    dev: &UsbScannedDevice,
    connected: &[(String, luracs_clients::DeviceAddress)],
) -> bool {
    connected.iter().any(|(dev_name, addr)| match addr {
        luracs_clients::DeviceAddress::Usb {
            vendor_id,
            product_id,
            serial,
        } => {
            dev.vendor_id == *vendor_id
                && dev.product_id == *product_id
                && match (dev.serial.as_deref(), serial.as_deref()) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => true,
                }
        }
        _ => dev
            .serial
            .as_deref()
            .is_some_and(|s| !s.is_empty() && dev_name.eq_ignore_ascii_case(s)),
    })
}

/// Sorts scanned USB devices with priority detectors first, then by product
/// name case-insensitively.
pub fn sort_usb_devices(mut devices: Vec<UsbScannedDevice>) -> Vec<UsbScannedDevice> {
    devices.sort_by(|a, b| {
        b.is_priority.cmp(&a.is_priority).then_with(|| {
            a.product
                .to_ascii_lowercase()
                .cmp(&b.product.to_ascii_lowercase())
        })
    });
    devices
}

impl UsbWindow {
    /// Fixed viewport base size at [`BASE_FONT_SIZE`](luracs_egui_kit::chrome::BASE_FONT_SIZE).
    pub const BASE_SIZE: [f32; 2] = [460.0, 360.0];

    /// Internal workbench helper exposed across frontend crates.
    pub fn can_connect(&self) -> bool {
        self.selected_idx
            .and_then(|i| self.devices.get(i))
            .is_some()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub const fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub const fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// Creates an idle USB connection dialog.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            scanning: false,
            rx: None,
            devices: Vec::new(),
            selected_idx: None,
            selected_kind: UsbDeviceKind::Auto,
            use_gps: false,
            error_message: None,
        }
    }

    fn supports_gps_for_selection(&self) -> bool {
        if self.selected_kind.supports_gps() {
            return true;
        }
        if self.selected_kind == UsbDeviceKind::Auto
            && let Some(dev) = self.selected_idx.and_then(|i| self.devices.get(i))
        {
            return self
                .selected_kind
                .resolve(dev.vendor_id, dev.product_id, &dev.product)
                .is_some_and(UsbDeviceKind::supports_gps);
        }
        false
    }

    fn build_command_for(&self, dev: &UsbScannedDevice) -> ConnectionCommand {
        let supports_gps = self
            .selected_kind
            .resolve(dev.vendor_id, dev.product_id, &dev.product)
            .is_some_and(UsbDeviceKind::supports_gps);
        ConnectionCommand::Usb {
            vendor_id: dev.vendor_id,
            product_id: dev.product_id,
            serial: dev.serial.clone(),
            product: dev.product.clone(),
            kind: self.selected_kind,
            use_gps: self.use_gps && supports_gps,
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn poll_scan(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(res) = rx.try_recv()
        {
            self.scanning = false;
            self.rx = None;
            match res {
                Ok(devs) => {
                    self.devices = sort_usb_devices(devs);
                }
                Err(err) => {
                    self.error_message = Some(err);
                }
            }
        }
    }

    /// Removes any already-connected devices from the scanned list and preserves
    /// the current selection if it remains available.
    pub fn prune_connected(&mut self, connected: &[(String, luracs_clients::DeviceAddress)]) {
        if connected.is_empty() || self.devices.is_empty() {
            return;
        }
        let selected = self.selected_idx.and_then(|i| self.devices.get(i).cloned());
        self.devices
            .retain(|dev| !is_usb_device_connected(dev, connected));
        self.selected_idx = selected.and_then(|sel| self.devices.iter().position(|d| d == &sel));
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;

        ui.horizontal(|ui| {
            ui.label("Device Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "usb_device_kind",
                &mut self.selected_kind,
                UsbDeviceKind::ALL.iter().map(|&k| (k, k.label())),
            )
            .a11y_label("Device Type")
            .show(ui);
        });

        if self.supports_gps_for_selection() {
            Checkbox::new(Bind::bound(&mut self.use_gps))
                .label("Use for GPS")
                .show(ui);
        } else {
            self.use_gps = false;
        }

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        if self.scanning {
            ui.label("Scanning USB bus...");
        } else if self.devices.is_empty() {
            ui.weak("No USB devices found.");
        } else {
            for (idx, dev) in self.devices.iter().enumerate() {
                let prefix = if dev.is_priority { "☢ " } else { "" };
                let serial_str = dev.serial.as_deref().unwrap_or("no serial");
                let label = format!(
                    "{prefix}{} ({:04x}:{:04x}, {serial_str})",
                    dev.product, dev.vendor_id, dev.product_id
                );
                let resp = Button::new(label)
                    .variant(if self.selected_idx == Some(idx) {
                        Variant::look(Emphasis::Soft, Tone::Accent)
                    } else {
                        Variant::GHOST
                    })
                    .show(ui);
                if resp.clicked() {
                    self.selected_idx = Some(idx);
                }
                if resp.double_clicked() {
                    self.selected_idx = Some(idx);
                    body_request = Some(self.build_command_for(dev));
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
            .enabled(self.can_connect())
            .show(ui)
            .clicked();
        (cancel_clicked, connect_clicked)
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn selected_command(&self) -> Option<ConnectionCommand> {
        self.selected_idx
            .and_then(|i| self.devices.get(i))
            .map(|dev| self.build_command_for(dev))
    }
    /// Spawns a background USB bus scan and requests repaint upon completion.
    pub fn start_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.devices.clear();
        self.selected_idx = None;
        self.error_message = None;
        self.scanning = true;

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let ctx_clone = ctx.clone();

        handle.spawn(async move {
            let res = scan_usb_devices().await;
            drop(tx.send(res));
            ctx_clone.request_repaint();
        });
    }
}

impl Default for UsbWindow {
    fn default() -> Self {
        Self::new()
    }
}
