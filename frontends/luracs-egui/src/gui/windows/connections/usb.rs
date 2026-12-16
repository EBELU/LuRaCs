//! USB detector discovery and connection window.

use std::sync::mpsc;

use eframe::egui;
use tokio::runtime::Handle;

use crate::gui::chrome::{StatusMessage, ViewportShell, WindowPolicy};
use crate::gui::events::{ConnectionCommand, UsbDeviceKind};

/// Single USB device returned by an asynchronous bus enumeration scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbScannedDevice {
    /// USB Vendor ID (`idVendor`).
    pub vendor_id: u16,
    /// USB Product ID (`idProduct`).
    pub product_id: u16,
    /// Optional USB serial number string.
    pub serial: Option<String>,
    /// Human-readable product name.
    pub product: String,
    /// Platform USB bus identifier.
    pub bus_id: String,
    /// USB device address on [`Self::bus_id`].
    pub device_address: u8,
    /// Whether the device matches a known supported detector VID/PID.
    pub is_priority: bool,
}

/// Floating viewport for enumerating and connecting to USB radiation detectors.
pub struct UsbWindow {
    /// Whether the USB connection viewport is currently open.
    pub open: bool,
    pub(super) scanning: bool,
    pub(super) rx: Option<mpsc::Receiver<Result<Vec<UsbScannedDevice>, String>>>,
    pub(super) devices: Vec<UsbScannedDevice>,
    selected_idx: Option<usize>,
    selected_kind: UsbDeviceKind,
    pub(super) error_message: Option<String>,
    /// Outbox of GUI actions emitted when the user initiates a USB connection.
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for UsbWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl UsbWindow {
    /// Fixed viewport base size at [`BASE_FONT_SIZE`](crate::gui::chrome::BASE_FONT_SIZE).
    pub const BASE_SIZE: [f32; 2] = [460.0, 360.0];

    /// Creates a closed [`UsbWindow`] with empty device list and auto-detected device kind.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            scanning: false,
            rx: None,
            devices: Vec::new(),
            selected_idx: None,
            selected_kind: UsbDeviceKind::Auto,
            error_message: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Opens the viewport and immediately starts a USB enumeration scan on `handle`.
    pub fn open_and_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.open = true;
        self.start_scan(handle, ctx);
    }

    /// Spawns a background USB enumeration scan on `handle` and wakes `ctx` on completion.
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

    /// Renders the USB connection viewport and polls scan results; no-ops when closed.
    pub fn render(&mut self, ui: &egui::Ui, handle: &Handle) {
        if !self.open {
            return;
        }

        self.poll_scan();

        let (request, rescan_requested, close_requested) = self.render_viewport(ui);

        if rescan_requested {
            self.start_scan(handle, ui.ctx());
        }
        if close_requested {
            self.open = false;
        }
        if let Some(req) = request {
            self.gui_actions
                .push(crate::gui::GuiAction::Connection(req));
        }
    }

    pub(super) fn render_viewport(&mut self, ui: &egui::Ui) -> (Option<ConnectionCommand>, bool, bool) {
        let mut body_request = None;
        let mut body_close = false;
        let mut rescan_requested = false;
        let mut cancel_clicked = false;
        let mut connect_clicked = false;

        let scanning = self.scanning;
        let can_connect = self
            .selected_idx
            .and_then(|i| self.devices.get(i))
            .is_some();
        let error_text = self.error_message.clone();

        let outcome = ViewportShell::new(
            "connection_window_usb",
            "Select USB Device",
            WindowPolicy::Fixed {
                base_size: Self::BASE_SIZE,
            },
        )
        .status(error_text.as_deref().map(StatusMessage::error))
        .show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.label("Device Type:");
                    egui::ComboBox::from_id_salt("usb_device_kind")
                        .selected_text(self.selected_kind.label())
                        .show_ui(ui, |ui| {
                            for kind in UsbDeviceKind::ALL {
                                ui.selectable_value(&mut self.selected_kind, kind, kind.label());
                            }
                        });
                });

                ui.separator();

                if self.scanning {
                    ui.label("Scanning USB bus...");
                } else if self.devices.is_empty() {
                    ui.label("No USB devices found.");
                } else {
                    for (idx, dev) in self.devices.iter().enumerate() {
                        let prefix = if dev.is_priority { "☢ " } else { "" };
                        let serial_str = dev.serial.as_deref().unwrap_or("no serial");
                        let label = format!(
                            "{prefix}{} ({:04x}:{:04x}, {serial_str})",
                            dev.product, dev.vendor_id, dev.product_id
                        );
                        let resp = ui.selectable_label(self.selected_idx == Some(idx), label);
                        if resp.clicked() {
                            self.selected_idx = Some(idx);
                        }
                        if resp.double_clicked() {
                            self.selected_idx = Some(idx);
                            body_request = Some(ConnectionCommand::Usb {
                                vendor_id: dev.vendor_id,
                                product_id: dev.product_id,
                                serial: dev.serial.clone(),
                                product: dev.product.clone(),
                                kind: self.selected_kind,
                            });
                            body_close = true;
                        }
                    }
                }
            },
            |ui| {
                if ui
                    .add_enabled(!scanning, egui::Button::new("Rescan"))
                    .clicked()
                {
                    rescan_requested = true;
                }
            },
            |ui| {
                if ui.button("Cancel").clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .add_enabled(can_connect, egui::Button::new("Connect"))
                    .clicked()
                {
                    connect_clicked = true;
                }
            },
        );

        let (request, close_requested) =
            if connect_clicked && let Some(dev) = self.selected_idx.and_then(|i| self.devices.get(i)) {
                (
                    Some(ConnectionCommand::Usb {
                        vendor_id: dev.vendor_id,
                        product_id: dev.product_id,
                        serial: dev.serial.clone(),
                        product: dev.product.clone(),
                        kind: self.selected_kind,
                    }),
                    true,
                )
            } else {
                (body_request, body_close || cancel_clicked || outcome.close_requested)
            };
        (request, rescan_requested, close_requested)
    }
    pub(super) fn poll_scan(&mut self) {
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
}

/// Sorts enumerated USB devices with priority detectors first, then by product name and VID/PID.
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
