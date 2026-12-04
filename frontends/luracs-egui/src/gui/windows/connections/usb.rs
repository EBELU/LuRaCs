use std::sync::mpsc;

use eframe::egui;
use tokio::runtime::Handle;

use crate::gui::events::{ConnectionCommand, UsbDeviceKind};

use super::{render_scan_footer, show_connection_viewport};

// ---------------------------------------------------------------------------
// USB Connection Window
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbScannedDevice {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial: Option<String>,
    pub product: String,
    pub bus_id: String,
    pub device_address: u8,
    pub is_priority: bool,
}

pub struct UsbWindow {
    pub open: bool,
    pub(super) scanning: bool,
    pub(super) rx: Option<mpsc::Receiver<Result<Vec<UsbScannedDevice>, String>>>,
    pub(super) devices: Vec<UsbScannedDevice>,
    selected_idx: Option<usize>,
    selected_kind: UsbDeviceKind,
    pub(super) error_message: Option<String>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for UsbWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl UsbWindow {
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
    pub fn open_and_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.open = true;
        self.start_scan(handle, ctx);
    }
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
    pub fn render(&mut self, ui: &egui::Ui, handle: &Handle) {
        if !self.open {
            return;
        }

        self.poll_scan();

        let ((request, rescan_requested), close_requested) = show_connection_viewport(
            ui,
            "connection_window_usb",
            "Select USB Device",
            [460.0, 360.0],
            false,
            |ui| {
                let (req, rescan, close) = self.render_contents(ui);
                ((req, rescan), close)
            },
        );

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
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
    ) -> (Option<ConnectionCommand>, bool, bool) {
        let mut request = None;
        let mut close_requested = false;
        let mut rescan_requested = false;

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

        if let Some(err) = &self.error_message {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 40.0)
            .show(ui, |ui| {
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
                            request = Some(ConnectionCommand::Usb {
                                vendor_id: dev.vendor_id,
                                product_id: dev.product_id,
                                serial: dev.serial.clone(),
                                product: dev.product.clone(),
                                kind: self.selected_kind,
                            });
                            close_requested = true;
                        }
                    }
                }
            });

        ui.separator();

        let can_connect = self
            .selected_idx
            .and_then(|i| self.devices.get(i))
            .is_some();
        let (rescan_clicked, cancel_clicked, connect_clicked) =
            render_scan_footer(ui, self.scanning, can_connect);
        rescan_requested |= rescan_clicked;
        close_requested |= cancel_clicked;
        if connect_clicked && let Some(dev) = self.selected_idx.and_then(|i| self.devices.get(i)) {
            request = Some(ConnectionCommand::Usb {
                vendor_id: dev.vendor_id,
                product_id: dev.product_id,
                serial: dev.serial.clone(),
                product: dev.product.clone(),
                kind: self.selected_kind,
            });
            close_requested = true;
        }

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
    let list = nusb::list_devices()
        .await
        .map_err(|e| format!("USB enumeration failed: {e}"))?;

    let mut out = Vec::new();
    for dev in list {
        let vid = dev.vendor_id();
        let pid = dev.product_id();
        let is_priority = matches!(vid, 0x0483 | 0x0A2D);
        let product = dev
            .product_string()
            .map_or_else(|| format!("USB {vid:04x}:{pid:04x}"), str::to_string);
        let serial = dev.serial_number().map(str::to_string);
        out.push(UsbScannedDevice {
            vendor_id: vid,
            product_id: pid,
            serial,
            product,
            bus_id: dev.bus_id().to_string(),
            device_address: dev.device_address(),
            is_priority,
        });
    }

    Ok(out)
}

