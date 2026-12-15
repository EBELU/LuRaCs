use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::gui::events::{BleDeviceKind, ConnectionCommand};

// ---------------------------------------------------------------------------
// Bluetooth (BLE) Connection Window
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleScannedDevice {
    pub name: String,
    pub address: String,
    pub rssi: Option<i16>,
    pub is_priority: bool,
}

pub(super) enum BleScanMessage {
    Finished(Result<Vec<BleScannedDevice>, String>),
}

pub struct BluetoothWindow {
    pub open: bool,
    scan_duration: Duration,
    pub(super) scanning: bool,
    pub(super) scan_started_at: Option<Instant>,
    cancel_tx: Option<watch::Sender<bool>>,
    pub(super) rx: Option<mpsc::Receiver<BleScanMessage>>,
    pub(super) devices: Vec<BleScannedDevice>,
    selected_idx: Option<usize>,
    selected_kind: BleDeviceKind,
    pub(super) error_message: Option<String>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for BluetoothWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl BluetoothWindow {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            scan_duration: Duration::from_secs(5),
            scanning: false,
            scan_started_at: None,
            cancel_tx: None,
            rx: None,
            devices: Vec::new(),
            selected_idx: None,
            selected_kind: BleDeviceKind::Auto,
            error_message: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }
    pub fn open_and_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.open = true;
        self.start_scan(handle, ctx);
    }
    pub fn start_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.cancel_scan();
        self.devices.clear();
        self.selected_idx = None;
        self.error_message = None;
        self.scanning = true;
        self.scan_started_at = Some(Instant::now());

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel_tx = Some(cancel_tx);

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        let duration = self.scan_duration;
        let ctx_clone = ctx.clone();

        handle.spawn(async move {
            let result = scan_ble_devices(duration, cancel_rx).await;
            drop(tx.send(BleScanMessage::Finished(result)));
            ctx_clone.request_repaint();
        });
    }
    pub fn cancel_scan(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(true);
        }
        self.scanning = false;
        self.scan_started_at = None;
        self.rx = None;
    }

    pub(crate) fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub(crate) const fn is_scanning(&self) -> bool {
        self.scanning
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub(crate) fn can_connect(&self) -> bool {
        self.selected_idx
            .and_then(|i| self.devices.get(i))
            .is_some()
    }

    pub(crate) fn selected_command(&self) -> Option<ConnectionCommand> {
        self.selected_idx
            .and_then(|i| self.devices.get(i))
            .map(|dev| ConnectionCommand::Ble {
                name: dev.name.clone(),
                address: dev.address.clone(),
                kind: self.selected_kind,
            })
    }

    pub(crate) fn render_body(&mut self, ui: &mut egui::Ui) -> (Option<ConnectionCommand>, bool) {
        let mut body_request = None;
        let mut body_close = false;

        ui.horizontal(|ui| {
            ui.label("Device Type:");
            luracs_ui_kit::CraftSelect::new("ble_device_kind", self.selected_kind.label()).show(
                ui,
                |ui| {
                    for kind in BleDeviceKind::ALL {
                        luracs_ui_kit::CraftSelect::option_value(
                            ui,
                            &mut self.selected_kind,
                            kind,
                            kind.label(),
                        );
                    }
                },
            );
        });

        luracs_ui_kit::Divider::horizontal().show(ui);

        if self.scanning {
            let remaining = self.scan_started_at.map_or(0, |t| {
                self.scan_duration
                    .saturating_sub(t.elapsed())
                    .as_secs_f64()
                    .ceil() as u64
            });
            if remaining > 0 {
                ui.label(format!("Scanning... {remaining}s"));
            } else {
                ui.label("Finishing scan...");
            }
        } else if self.devices.is_empty() {
            ui.label("No Bluetooth devices found.");
        } else {
            for (idx, dev) in self.devices.iter().enumerate() {
                let prefix = if dev.is_priority { "☢ " } else { "" };
                let rssi_str = dev.rssi.map_or_else(String::new, |r| format!(" ({r} dBm)"));
                let label = format!("{prefix}{} [{}]{rssi_str}", dev.name, dev.address);
                let resp = ui.selectable_label(self.selected_idx == Some(idx), label);
                if resp.clicked() {
                    self.selected_idx = Some(idx);
                }
                if resp.double_clicked() {
                    self.selected_idx = Some(idx);
                    body_request = Some(ConnectionCommand::Ble {
                        name: dev.name.clone(),
                        address: dev.address.clone(),
                        kind: self.selected_kind,
                    });
                    body_close = true;
                }
            }
        }

        (body_request, body_close)
    }

    pub(crate) fn render_footer_left(&self, ui: &mut egui::Ui) -> bool {
        ui.add_enabled(!self.scanning, egui::Button::new("Rescan"))
            .clicked()
    }

    pub(crate) fn render_footer_right(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let cancel_clicked = ui.button("Cancel").clicked();
        let connect_clicked = ui
            .add_enabled(self.can_connect(), egui::Button::new("Connect"))
            .clicked();
        (cancel_clicked, connect_clicked)
    }

    pub(crate) fn poll_scan(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok(BleScanMessage::Finished(res)) = rx.try_recv()
        {
            self.scanning = false;
            self.scan_started_at = None;
            self.cancel_tx = None;
            self.rx = None;
            match res {
                Ok(devs) => {
                    tracing::debug!(count = devs.len(), "BLE scan UI updated");
                    self.devices = sort_ble_devices(devs);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "BLE scan failed");
                    self.error_message = Some(err);
                }
            }
        }
    }
}

pub fn sort_ble_devices(mut devices: Vec<BleScannedDevice>) -> Vec<BleScannedDevice> {
    devices.sort_by(|a, b| {
        b.is_priority.cmp(&a.is_priority).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    devices
}

async fn scan_ble_devices(
    duration: Duration,
    cancel: watch::Receiver<bool>,
) -> Result<Vec<BleScannedDevice>, String> {
    let peripherals = luracs_core::scan_ble_peripherals(duration, cancel).await?;
    Ok(peripherals
        .into_iter()
        .map(|dev| {
            let name = dev.name.unwrap_or_else(|| dev.address.clone());
            let lower = name.to_ascii_lowercase();
            let is_priority = lower.contains("radiacode") || lower.contains("raysid");
            BleScannedDevice {
                name,
                address: dev.address,
                rssi: dev.rssi,
                is_priority,
            }
        })
        .collect())
}
