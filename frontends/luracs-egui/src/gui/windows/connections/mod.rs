//! Connection dialogs for Bluetooth (BLE), USB, Network, and Serial GPS devices.
//!
//! Ported from:
//! - `luracs/gui/windows/connection_window_bluetooth.py`
//! - `luracs/gui/windows/connection_window_usb.py`
//! - `luracs/gui/dialogs/connect_network_device.py`
//! - `luracs/gui/dialogs/connect_serial_gps.py`

mod ble;
mod driver_library;
mod network;
mod serial_gps;
#[cfg(test)]
mod tests;
mod usb;

pub use ble::{BleScannedDevice, BluetoothWindow, sort_ble_devices};
pub use driver_library::DriverLibraryDialog;
pub use network::NetworkWindow;
pub use serial_gps::{SerialGpsWindow, SerialPortEntry};
pub use usb::{UsbScannedDevice, UsbWindow, sort_usb_devices};

use eframe::egui;

pub(super) fn show_connection_viewport<R: Default>(
    ui: &egui::Ui,
    id: &str,
    title: &str,
    size: [f32; 2],
    resizable: bool,
    mut body: impl FnMut(&mut egui::Ui) -> (R, bool),
) -> (R, bool) {
    let mut result = R::default();
    let mut close_requested = false;
    let viewport_id = egui::ViewportId::from_hash_of(id);
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable);

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |ui, _class| {
            if ui.input(|i| i.viewport().close_requested()) {
                close_requested = true;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let (res, close) = body(ui);
                result = res;
                close_requested |= close;
            });
        });

    (result, close_requested)
}

pub(super) fn render_scan_footer(
    ui: &mut egui::Ui,
    scanning: bool,
    can_connect: bool,
) -> (bool, bool, bool) {
    let mut rescan = false;
    let mut cancel = false;
    let mut connect = false;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!scanning, egui::Button::new("Rescan"))
            .clicked()
        {
            rescan = true;
        }
        if ui.button("Cancel").clicked() {
            cancel = true;
        }
        if ui
            .add_enabled(can_connect, egui::Button::new("Connect"))
            .clicked()
        {
            connect = true;
        }
    });
    (rescan, cancel, connect)
}
