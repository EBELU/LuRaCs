//! Bluetooth Low Energy (BLE) detector discovery and connection window.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::gui::chrome::{StatusMessage, ViewportShell, WindowPolicy};
use crate::gui::events::{BleDeviceKind, ConnectionCommand};

/// Single BLE peripheral discovered during an asynchronous adapter scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleScannedDevice {
    /// Advertised device name.
    pub name: String,
    /// Platform-specific BLE address or identifier.
    pub address: String,
    /// Received signal strength in dBm, if reported by the adapter.
    pub rssi: Option<i16>,
    /// Whether the device matches a known supported detector prefix.
    pub is_priority: bool,
}

pub(super) enum BleScanMessage {
    Finished(Result<Vec<BleScannedDevice>, String>),
}

/// Floating viewport for scanning and connecting to BLE radiation detectors.
pub struct BluetoothWindow {
    /// Whether the Bluetooth connection viewport is currently open.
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
    /// Outbox of GUI actions emitted when the user initiates a BLE connection.
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for BluetoothWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl BluetoothWindow {
    /// Creates a closed [`BluetoothWindow`] with a 5-second default scan duration.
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

    /// Opens the viewport and immediately starts a BLE scan on `handle`.
    pub fn open_and_scan(&mut self, handle: &Handle, ctx: &egui::Context) {
        self.open = true;
        self.start_scan(handle, ctx);
    }

    /// Cancels any active scan and spawns a new asynchronous BLE scan on `handle`.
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

    /// Signals any in-flight BLE scan task to stop and clears scan receiver state.
    pub fn cancel_scan(&mut self) {
        // INVARIANT: Signal cancellation and drop `self.rx` together so a superseded
        // background scan cannot deliver stale results after a restart or window close.
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(true);
        }
        self.scanning = false;
        self.scan_started_at = None;
        self.rx = None;
    }

    /// Renders the Bluetooth connection viewport and polls scan results; no-ops when closed.
    pub fn render(&mut self, ui: &egui::Ui, handle: &Handle) {
        if !self.open {
            return;
        }

        self.poll_scan();
        if self.scanning {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }

        let (request, rescan_requested, close_requested) = self.render_viewport(ui);

        if rescan_requested {
            self.start_scan(handle, ui.ctx());
        }
        if close_requested {
            self.cancel_scan();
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
            "connection_window_bluetooth",
            "Select Bluetooth Device",
            WindowPolicy::Fixed {
                base_size: [440.0, 360.0],
            },
        )
        .status(error_text.as_deref().map(StatusMessage::error))
        .show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.label("Device Type:");
                    egui::ComboBox::from_id_salt("ble_device_kind")
                        .selected_text(self.selected_kind.label())
                        .show_ui(ui, |ui| {
                            for kind in BleDeviceKind::ALL {
                                ui.selectable_value(&mut self.selected_kind, kind, kind.label());
                            }
                        });
                });

                ui.separator();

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
                    Some(ConnectionCommand::Ble {
                        name: dev.name.clone(),
                        address: dev.address.clone(),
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

/// Sorts discovered BLE devices with priority detectors first, then strongest RSSI, then name.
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
